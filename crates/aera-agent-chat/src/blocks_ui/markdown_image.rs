//! Async loader and bounded cache for URI-backed [`ImageBlock`]s (local paths, `data:` URIs,
//! and remote `http(s)` URLs).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures::AsyncReadExt as _;
use gpui::http_client::{AsyncBody, http};
use gpui::{
    AnyElement, Context, CursorStyle, Image, MouseButton, SharedString, Task, div, prelude::*, px,
};
use smallvec::{SmallVec, smallvec};

use crate::chat_selection::{ChatLinkTarget, classify_chat_link};
use crate::chat_view::ChatView;
use crate::inline_image::{
    INLINE_IMAGE_FALLBACK_SIZE, LocalImageStamp, MAX_MARKDOWN_IMAGE_BYTES, decode_image_bytes,
    load_local_image_with_stamp, local_image_stamp,
};
use crate::model::{ChatBlockItem, ImageBlock, decode_persisted_image, sha256_hex};

const MAX_CACHED_MARKDOWN_IMAGES: usize = 32;

enum UriImageSourceKind {
    Local(PathBuf),
    DataUri(String),
    Remote(String),
}

enum MarkdownImageState {
    Loading {
        waiting_items: SmallVec<[u64; 2]>,
        #[allow(dead_code)]
        task: Task<()>,
    },
    Loaded {
        image: Arc<Image>,
        size: (u32, u32),
        local_stamp: Option<LocalImageStamp>,
    },
    Failed {
        message: SharedString,
        failed_items: SmallVec<[u64; 2]>,
    },
}

struct MarkdownImageEntry {
    last_used: u64,
    state: MarkdownImageState,
}

#[derive(Default)]
pub(crate) struct MarkdownImageCache {
    entries: HashMap<String, MarkdownImageEntry>,
    clock: u64,
}

impl MarkdownImageCache {
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.clock = 0;
    }

    pub(crate) fn remove(&mut self, key: &str) {
        self.entries.remove(key);
    }

    fn tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }

    fn prune_if_needed(&mut self) {
        if self.entries.len() <= MAX_CACHED_MARKDOWN_IMAGES {
            return;
        }
        let drop_n = self.entries.len() - MAX_CACHED_MARKDOWN_IMAGES;
        let mut candidates: Vec<(u64, String)> = self
            .entries
            .iter()
            .filter(|(_, entry)| !matches!(entry.state, MarkdownImageState::Loading { .. }))
            .map(|(key, entry)| (entry.last_used, key.clone()))
            .collect();
        if candidates.is_empty() {
            return;
        }
        candidates.sort_by_key(|(age, _)| *age);
        for (_, key) in candidates.into_iter().take(drop_n) {
            self.entries.remove(&key);
        }
    }
}

fn classify_uri_image(url: &str, working_dir: Option<&Path>) -> Option<UriImageSourceKind> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with("data:") {
        return Some(UriImageSourceKind::DataUri(trimmed.to_string()));
    }
    match classify_chat_link(trimmed)? {
        ChatLinkTarget::External(ext)
            if ext.starts_with("http://") || ext.starts_with("https://") =>
        {
            Some(UriImageSourceKind::Remote(ext))
        }
        ChatLinkTarget::External(_) => None,
        ChatLinkTarget::File { path, .. } => {
            let expanded = aera_ui::expand_tilde(&path);
            let resolved = if expanded.is_absolute() {
                expanded
            } else if let Some(cwd) = working_dir {
                cwd.join(expanded)
            } else {
                expanded
            };
            Some(UriImageSourceKind::Local(resolved))
        }
    }
}

fn uri_image_cache_key(kind: &UriImageSourceKind) -> String {
    match kind {
        UriImageSourceKind::Local(path) => format!("file:{}", path.to_string_lossy()),
        UriImageSourceKind::DataUri(uri) => format!("data:{}", sha256_hex(uri.as_bytes())),
        UriImageSourceKind::Remote(url) => format!("url:{url}"),
    }
}

fn url_path_hint(url: &str) -> Option<PathBuf> {
    let without_frag = url.split('#').next().unwrap_or(url);
    let without_query = without_frag.split('?').next().unwrap_or(without_frag);
    let path_part = without_query
        .split_once("://")
        .map_or(without_query, |(_, rest)| rest);
    let last_seg = path_part.rsplit('/').next()?;
    (!last_seg.is_empty()).then(|| PathBuf::from(last_seg))
}

async fn fetch_remote_image(
    http_client: Arc<dyn gpui::http_client::HttpClient>,
    url: String,
) -> Result<(Vec<u8>, Option<String>), String> {
    let mut response = http_client
        .get(&url, AsyncBody::empty(), true)
        .await
        .map_err(|_| "Failed to fetch image".to_string())?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status().as_u16()));
    }
    let content_type = response
        .headers()
        .get(http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(ToString::to_string);
    if let Some(len) = response
        .headers()
        .get(http::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        && len > MAX_MARKDOWN_IMAGE_BYTES
    {
        return Err("Image file is too large".to_string());
    }
    let max_bytes = usize::try_from(MAX_MARKDOWN_IMAGE_BYTES).unwrap_or(usize::MAX);
    let mut bytes = Vec::new();
    let mut chunk = vec![0u8; 16 * 1024];
    loop {
        let n = response
            .body_mut()
            .read(&mut chunk)
            .await
            .map_err(|_| "Failed to read image".to_string())?;
        if n == 0 {
            break;
        }
        if bytes.len().saturating_add(n) > max_bytes {
            return Err("Image file is too large".to_string());
        }
        bytes.extend_from_slice(&chunk[..n]);
    }
    Ok((bytes, content_type))
}

type LoadedImagePayload = (Arc<Image>, u32, u32, Option<LocalImageStamp>);

enum CacheLookup {
    Hit {
        image: Arc<Image>,
        size: (u32, u32),
        local_stamp: Option<LocalImageStamp>,
    },
    Loading,
    Failed(SharedString),
    NeedSpawn,
}

impl ChatView {
    pub(super) fn render_uri_image_block(
        &self,
        item: &ChatBlockItem,
        img_blk: &ImageBlock,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let item_id = item.id;
        let title = img_blk.display_title(item.author);
        let Some(uri) = img_blk.source_uri.as_deref() else {
            return div().into_any_element();
        };
        let Some(kind) = classify_uri_image(uri, self.turn_diff.working_dir.as_deref()) else {
            return self.render_uri_image_fallback(
                item_id,
                &title,
                "Unsupported image URL",
                focused,
                None,
            );
        };

        let cache_key = uri_image_cache_key(&kind);
        let lookup = {
            let mut cache = self.render_cache.markdown_images.borrow_mut();
            let tick = cache.tick();
            match cache.entries.get_mut(&cache_key) {
                Some(entry) => {
                    entry.last_used = tick;
                    match &mut entry.state {
                        MarkdownImageState::Loaded {
                            image,
                            size,
                            local_stamp,
                        } => CacheLookup::Hit {
                            image: Arc::clone(image),
                            size: *size,
                            local_stamp: *local_stamp,
                        },
                        MarkdownImageState::Loading { waiting_items, .. } => {
                            if !waiting_items.contains(&item_id) {
                                waiting_items.push(item_id);
                            }
                            CacheLookup::Loading
                        }
                        MarkdownImageState::Failed {
                            message,
                            failed_items,
                        } => {
                            if failed_items.contains(&item_id) {
                                CacheLookup::Failed(message.clone())
                            } else {
                                // A new block referencing a path that failed earlier (e.g. file
                                // written later by the agent) triggers a fresh load attempt.
                                CacheLookup::NeedSpawn
                            }
                        }
                    }
                }
                None => CacheLookup::NeedSpawn,
            }
        };

        match lookup {
            CacheLookup::Hit {
                image,
                size,
                local_stamp,
            } => {
                // Render immediately with the cached bitmap while hydrating `ImageBlock`
                // (and revalidating local file mtime/len in the background so overwritten files
                // refresh without blocking the UI thread).
                self.spawn_hydrate_or_revalidate_uri_image(
                    item_id,
                    cache_key,
                    kind,
                    Arc::clone(&image),
                    size,
                    local_stamp,
                    cx,
                );
                let zoom = img_blk.zoom.unwrap_or(1.0);
                let source_uri = img_blk.source_uri.as_deref().map(str::to_string);
                self.render_zoomable_inline_image(
                    item_id,
                    image,
                    size,
                    zoom,
                    source_uri,
                    focused,
                    cx.listener(move |this, _, window, cx| {
                        this.open_chat_image_viewer(item_id, Some(window), cx);
                    }),
                    cx,
                )
            }
            CacheLookup::Loading => {
                self.render_uri_image_fallback(item_id, &title, "Loading image…", focused, None)
            }
            CacheLookup::Failed(err) => {
                let retry_key = cache_key;
                let on_retry = cx.listener(move |this, _, _, cx| {
                    this.render_cache
                        .markdown_images
                        .borrow_mut()
                        .remove(&retry_key);
                    this.render_cache.row_cache.remove(item_id);
                    this.remeasure_item_by_id(item_id);
                    cx.notify();
                });
                self.render_uri_image_fallback(
                    item_id,
                    &title,
                    &err,
                    focused,
                    Some(Box::new(on_retry)),
                )
            }
            CacheLookup::NeedSpawn => {
                self.spawn_uri_image_load(item_id, cache_key, kind, cx);
                self.render_uri_image_fallback(item_id, &title, "Loading image…", focused, None)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_hydrate_or_revalidate_uri_image(
        &self,
        item_id: u64,
        cache_key: String,
        kind: UriImageSourceKind,
        cached_image: Arc<Image>,
        cached_size: (u32, u32),
        cached_stamp: Option<LocalImageStamp>,
        cx: &mut Context<Self>,
    ) {
        let key_for_task = cache_key.clone();
        let task = cx.spawn(async move |this, cx| {
            let resolved: Result<LoadedImagePayload, String> = match kind {
                UriImageSourceKind::Local(path) => {
                    cx.background_executor()
                        .spawn(async move {
                            let cur_stamp = local_image_stamp(&path);
                            if cur_stamp.is_some() && cur_stamp == cached_stamp {
                                return Ok((
                                    cached_image,
                                    cached_size.0,
                                    cached_size.1,
                                    cached_stamp,
                                ));
                            }
                            load_local_image_with_stamp(&path)
                        })
                        .await
                }
                UriImageSourceKind::DataUri(_) | UriImageSourceKind::Remote(_) => {
                    Ok((cached_image, cached_size.0, cached_size.1, cached_stamp))
                }
            };
            let _ = this.update(cx, |view, cx| {
                view.finish_uri_image_load(&key_for_task, resolved, cx);
            });
        });
        let mut cache = self.render_cache.markdown_images.borrow_mut();
        let tick = cache.tick();
        cache.entries.insert(
            cache_key,
            MarkdownImageEntry {
                last_used: tick,
                state: MarkdownImageState::Loading {
                    waiting_items: smallvec![item_id],
                    task,
                },
            },
        );
    }

    fn spawn_uri_image_load(
        &self,
        item_id: u64,
        cache_key: String,
        kind: UriImageSourceKind,
        cx: &mut Context<Self>,
    ) {
        let key_for_task = cache_key.clone();
        let http_client = match &kind {
            UriImageSourceKind::Remote(_) => Some(cx.http_client()),
            _ => None,
        };
        let task = cx.spawn(async move |this, cx| {
            let loaded: Result<LoadedImagePayload, String> = match kind {
                UriImageSourceKind::Local(path) => {
                    cx.background_executor()
                        .spawn(async move { load_local_image_with_stamp(&path) })
                        .await
                }
                UriImageSourceKind::DataUri(uri) => {
                    cx.background_executor()
                        .spawn(async move {
                            let (img, size) = decode_persisted_image(&uri, "");
                            match img {
                                Some(image) => {
                                    let (w, h) = size.unwrap_or(INLINE_IMAGE_FALLBACK_SIZE);
                                    Ok((image, w, h, None))
                                }
                                None => Err("Invalid data image".to_string()),
                            }
                        })
                        .await
                }
                UriImageSourceKind::Remote(url) => {
                    let Some(client) = http_client else {
                        return;
                    };
                    let path_hint = url_path_hint(&url);
                    match fetch_remote_image(client, url).await {
                        Ok((bytes, mime_hint)) => {
                            cx.background_executor()
                                .spawn(async move {
                                    decode_image_bytes(
                                        bytes,
                                        path_hint.as_deref(),
                                        mime_hint.as_deref(),
                                    )
                                    .map(|(img, w, h)| (img, w, h, None))
                                })
                                .await
                        }
                        Err(err) => Err(err),
                    }
                }
            };
            let _ = this.update(cx, |view, cx| {
                view.finish_uri_image_load(&key_for_task, loaded, cx);
            });
        });
        let mut cache = self.render_cache.markdown_images.borrow_mut();
        let tick = cache.tick();
        cache.entries.insert(
            cache_key,
            MarkdownImageEntry {
                last_used: tick,
                state: MarkdownImageState::Loading {
                    waiting_items: smallvec![item_id],
                    task,
                },
            },
        );
    }

    fn finish_uri_image_load(
        &mut self,
        cache_key: &str,
        loaded: Result<LoadedImagePayload, String>,
        cx: &mut Context<Self>,
    ) {
        let waiters = {
            let mut cache = self.render_cache.markdown_images.borrow_mut();
            let tick = cache.tick();
            let waiters = match cache.entries.get(cache_key) {
                Some(entry) => match &entry.state {
                    MarkdownImageState::Loading { waiting_items, .. } => waiting_items.clone(),
                    _ => SmallVec::new(),
                },
                None => SmallVec::new(),
            };
            let new_state = match &loaded {
                Ok((image, w, h, stamp)) => MarkdownImageState::Loaded {
                    image: Arc::clone(image),
                    size: (*w, *h),
                    local_stamp: *stamp,
                },
                Err(msg) => MarkdownImageState::Failed {
                    message: SharedString::from(msg.clone()),
                    failed_items: waiters.clone(),
                },
            };
            cache.entries.insert(
                cache_key.to_string(),
                MarkdownImageEntry {
                    last_used: tick,
                    state: new_state,
                },
            );
            cache.prune_if_needed();
            waiters
        };

        if let Ok((image, w, h, _)) = loaded {
            for &waiter_id in &waiters {
                if let Some(item) = self.model.items.iter_mut().find(|it| it.id == waiter_id)
                    && let Some(img_blk) = item.as_image_mut()
                {
                    img_blk.image = Some(Arc::clone(&image));
                    img_blk.size = Some((w, h));
                    item.bump_content_revision();
                }
            }
        }
        for waiter_id in waiters {
            self.render_cache.row_cache.remove(waiter_id);
            self.remeasure_item_by_id(waiter_id);
        }
        cx.notify();
    }

    #[allow(clippy::type_complexity)]
    fn render_uri_image_fallback(
        &self,
        item_id: u64,
        title: &str,
        status: &str,
        focused: bool,
        on_retry: Option<Box<dyn Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App)>>,
    ) -> AnyElement {
        let t = &self.theme;
        let accent = t.accent;
        div()
            .w_full()
            .flex()
            .child(
                div()
                    .id(("md-img-fallback", item_id))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(7.))
                    .bg(if focused { t.hover } else { t.surface })
                    .border_1()
                    .border_color(if focused { accent } else { t.border })
                    .text_size(aera_ui::rem_px(12.5))
                    .text_color(t.muted)
                    .child(div().text_color(t.fg).child(title.to_string()))
                    .child(format!("— {status}"))
                    .when_some(on_retry, |d, handler| {
                        d.child(
                            div()
                                .id(("md-img-retry", item_id))
                                .pl(px(4.))
                                .text_color(accent)
                                .cursor(CursorStyle::PointingHand)
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(move |ev, window, cx| handler(ev, window, cx))
                                .child("Retry"),
                        )
                    }),
            )
            .into_any_element()
    }
}
