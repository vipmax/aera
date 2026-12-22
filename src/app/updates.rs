use std::time::Duration;

use super::{AeraApp, Context, Window};
use crate::update::{
    AvailableUpdate, CURRENT_VERSION, UpdateCheckResult, UpdateState, check_for_update,
    download_dmg_bytes_with_progress, fetch_expected_sha256, spawn_relaunch_helper,
    verify_and_install_dmg,
};

const UPDATE_POLL_INTERVAL: Duration = Duration::from_mins(30);
const UPDATE_STARTUP_RETRY_DELAY: Duration = Duration::from_mins(5);

fn progress_fraction(downloaded: u64, total: Option<u64>) -> Option<f32> {
    let total = total.filter(|&t| t > 0)?;
    let permille = downloaded
        .saturating_mul(1000)
        .checked_div(total)
        .unwrap_or(0)
        .min(1000);
    let permille_u16 = u16::try_from(permille).unwrap_or(1000);
    Some(f32::from(permille_u16) / 1000.0)
}

impl AeraApp {
    pub(crate) fn spawn_startup_update_check(&mut self, cx: &mut Context<Self>) {
        self.start_update_check(true, cx);
        self.update_poll_task = Some(Self::spawn_periodic_update_poll(
            UPDATE_STARTUP_RETRY_DELAY,
            UPDATE_POLL_INTERVAL,
            cx,
        ));
    }

    pub(crate) fn spawn_periodic_update_poll(
        startup_retry_delay: Duration,
        poll_interval: Duration,
        cx: &mut Context<Self>,
    ) -> gpui::Task<()> {
        let background = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let initial_wait = startup_retry_delay.min(poll_interval);
            background.timer(initial_wait).await;

            let Ok(needs_quick_retry) =
                this.read_with(cx, |app, _| matches!(app.update_state, UpdateState::Idle))
            else {
                return;
            };

            if !needs_quick_retry
                && let Some(remaining) = poll_interval.checked_sub(initial_wait)
                && !remaining.is_zero()
            {
                background.timer(remaining).await;
            }
            if this
                .update(cx, |app, cx| app.start_update_check(true, cx))
                .is_err()
            {
                return;
            }

            loop {
                background.timer(poll_interval).await;
                if this
                    .update(cx, |app, cx| app.start_update_check(true, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
    }

    pub(crate) fn check_for_updates_manually(&mut self, cx: &mut Context<Self>) {
        self.start_update_check(false, cx);
    }

    pub(crate) fn current_available_update(&self) -> Option<AvailableUpdate> {
        match &self.update_state {
            UpdateState::Available(update) => Some(update.clone()),
            UpdateState::Failed { update, .. } => update.clone(),
            _ => None,
        }
    }

    fn start_update_check(&mut self, silent_on_error: bool, cx: &mut Context<Self>) {
        if matches!(
            self.update_state,
            UpdateState::Checking
                | UpdateState::Installing { .. }
                | UpdateState::ReadyToRestart { .. }
        ) {
            return;
        }

        let prior_update = self.current_available_update();
        self.update_generation = self.update_generation.wrapping_add(1);
        let gen_id = self.update_generation;
        if !silent_on_error {
            self.update_state = UpdateState::Checking;
            cx.notify();
        }

        let http_client = cx.http_client();
        let background = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let result = check_for_update(http_client, CURRENT_VERSION, &background).await;
            let _ = this.update(cx, |app, cx| {
                if app.update_generation != gen_id {
                    return;
                }
                match result {
                    Ok(UpdateCheckResult::UpToDate) => {
                        app.update_state = UpdateState::UpToDate;
                        cx.notify();
                    }
                    Ok(UpdateCheckResult::UpdateAvailable(update)) => {
                        let unchanged_version = app
                            .current_available_update()
                            .is_some_and(|prev| prev.version == update.version);
                        // Don't erase an active install error for the same version on a silent background poll.
                        if silent_on_error
                            && unchanged_version
                            && matches!(
                                app.update_state,
                                UpdateState::Failed {
                                    update: Some(_),
                                    ..
                                }
                            )
                        {
                            return;
                        }
                        if !unchanged_version || !silent_on_error {
                            app.update_badge_dismissed = false;
                        }
                        app.update_state = UpdateState::Available(update);
                        cx.notify();
                    }
                    Err(err) => {
                        if !silent_on_error {
                            app.update_state = UpdateState::Failed {
                                message: err.to_string().into(),
                                update: prior_update,
                            };
                            cx.notify();
                        }
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn install_available_update(&mut self, cx: &mut Context<Self>) {
        let Some(update) = self.current_available_update() else {
            return;
        };
        if matches!(
            self.update_state,
            UpdateState::Installing { .. } | UpdateState::ReadyToRestart { .. }
        ) {
            return;
        }

        self.update_generation = self.update_generation.wrapping_add(1);
        let gen_id = self.update_generation;
        let asset_size = update.dmg_asset.as_ref().and_then(|a| a.size);
        self.update_badge_dismissed = false;
        self.update_state = UpdateState::Installing {
            update: update.clone(),
            stage: "Fetching release checksum...".into(),
            progress: None,
            downloaded_bytes: 0,
            total_bytes: asset_size,
        };
        cx.notify();

        let http_client = cx.http_client();
        let background = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let mut cached_token = None;
            let expected_hash = match fetch_expected_sha256(
                http_client.clone(),
                &update,
                &mut cached_token,
                &background,
            )
            .await
            {
                Ok(hash) => hash,
                Err(err) => {
                    let _ = this.update(cx, |app, cx| {
                        if app.update_generation == gen_id {
                            app.update_state = UpdateState::Failed {
                                message: err.to_string().into(),
                                update: Some(update),
                            };
                            cx.notify();
                        }
                    });
                    return;
                }
            };

            let stage_download: gpui::SharedString =
                format!("Downloading v{}...", update.version).into();
            let should_continue = this
                .update(cx, |app, cx| {
                    if app.update_generation != gen_id {
                        return false;
                    }
                    app.update_state = UpdateState::Installing {
                        update: update.clone(),
                        stage: stage_download.clone(),
                        progress: asset_size.map(|_| 0.0),
                        downloaded_bytes: 0,
                        total_bytes: asset_size,
                    };
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !should_continue {
                return;
            }

            let mut progress_cb = |downloaded: u64, total: Option<u64>| {
                let effective_total = total.or(asset_size);
                let progress = progress_fraction(downloaded, effective_total);
                let _ = this.update(cx, |app, cx| {
                    if app.update_generation != gen_id {
                        return;
                    }
                    app.update_state = UpdateState::Installing {
                        update: update.clone(),
                        stage: stage_download.clone(),
                        progress,
                        downloaded_bytes: downloaded,
                        total_bytes: effective_total,
                    };
                    cx.notify();
                });
            };
            let (dmg_name, dmg_bytes) = match download_dmg_bytes_with_progress(
                http_client,
                &update,
                &mut cached_token,
                &background,
                &mut progress_cb,
            )
            .await
            {
                Ok(res) => res,
                Err(err) => {
                    let _ = this.update(cx, |app, cx| {
                        if app.update_generation == gen_id {
                            app.update_state = UpdateState::Failed {
                                message: err.to_string().into(),
                                update: Some(update),
                            };
                            cx.notify();
                        }
                    });
                    return;
                }
            };

            let dmg_size = dmg_bytes.len() as u64;
            let should_continue = this
                .update(cx, |app, cx| {
                    if app.update_generation != gen_id {
                        return false;
                    }
                    app.update_state = UpdateState::Installing {
                        update: update.clone(),
                        stage: "Verifying & installing update...".into(),
                        progress: Some(1.0),
                        downloaded_bytes: dmg_size,
                        total_bytes: Some(dmg_size),
                    };
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !should_continue {
                return;
            }

            let install_res =
                verify_and_install_dmg(dmg_name, dmg_bytes, expected_hash, &background).await;
            let _ = this.update(cx, |app, cx| {
                if app.update_generation != gen_id {
                    return;
                }
                match install_res {
                    Ok(target_app) => {
                        app.update_state = UpdateState::ReadyToRestart { update, target_app };
                    }
                    Err(err) => {
                        app.update_state = UpdateState::Failed {
                            message: err.to_string().into(),
                            update: Some(update),
                        };
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn restart_to_apply_update(&mut self, cx: &mut Context<Self>) {
        if self.update_restart_in_flight {
            return;
        }
        let UpdateState::ReadyToRestart { update, target_app } = &self.update_state else {
            return;
        };
        self.update_restart_in_flight = true;
        let update = update.clone();
        let target_app = target_app.clone();
        let background = cx.background_executor().clone();
        // Spawn the relaunch helper off the UI thread so Windows `CreateProcessW` cannot pump
        // the Win32 message loop and re-enter GPUI while `AppCell` is mutably borrowed.
        cx.spawn(async move |this, cx| {
            let result = background
                .spawn(async move { spawn_relaunch_helper(&target_app) })
                .await;
            let _ = this.update(cx, |app, cx| match result {
                Ok(()) => cx.quit(),
                Err(err) => {
                    app.update_restart_in_flight = false;
                    app.update_state = UpdateState::Failed {
                        message: err.into(),
                        update: Some(update),
                    };
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn dismiss_available_update(&mut self, cx: &mut Context<Self>) {
        if !self.update_badge_dismissed {
            self.update_badge_dismissed = true;
            cx.notify();
        }
    }

    pub(crate) fn open_settings_for_updates(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.project_popover.close();
        self.branch_popover.open = false;
        self.branch_popover.new_worktree_open = false;
        self.branch_popover.worktree_error = None;
        self.settings_ui.popup_open = true;
        self.settings_ui.search_open = true;
        self.settings_ui
            .search_input
            .update(cx, |input, cx| input.set_value("update", cx));
        self.focus_settings_search(window, cx);
        cx.notify();
    }
}
