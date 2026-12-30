//! Rich language and file-type SVG icons for Aera.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use gpui::{
    AnyElement, App, Bounds, Corners, DevicePixels, Hsla, ImageCacheError, ImageSource,
    IntoElement, ObjectFit, Pixels, RenderImage, Rgba, SharedString, Size, Styled, StyledImage,
    SvgSize, TransformationMatrix, Window, fill, img, rgb, svg,
};

/// Embedded multi-color SVG icon assets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BrandIcon {
    Astro,
    Bun,
    C,
    Clojure,
    CPlusPlus,
    CSharp,
    Css3,
    Dart,
    Docker,
    Elixir,
    Env,
    Eslint,
    Git,
    Go,
    Graphql,
    Haskell,
    Html5,
    Java,
    Javascript,
    Json,
    Kotlin,
    Kubernetes,
    Lua,
    Markdown,
    Nextjs,
    Nix,
    Npm,
    Php,
    Pnpm,
    Prettier,
    Prisma,
    Python,
    React,
    Ruby,
    Rust,
    Sass,
    Scala,
    Shell,
    Sql,
    Svelte,
    Svg,
    Tailwind,
    Terraform,
    Toml,
    Typescript,
    Vite,
    Vue,
    Yaml,
    Yarn,
    Zig,
}

impl BrandIcon {
    pub const ALL: [Self; 50] = [
        Self::Astro,
        Self::Bun,
        Self::C,
        Self::Clojure,
        Self::CPlusPlus,
        Self::CSharp,
        Self::Css3,
        Self::Dart,
        Self::Docker,
        Self::Elixir,
        Self::Env,
        Self::Eslint,
        Self::Git,
        Self::Go,
        Self::Graphql,
        Self::Haskell,
        Self::Html5,
        Self::Java,
        Self::Javascript,
        Self::Json,
        Self::Kotlin,
        Self::Kubernetes,
        Self::Lua,
        Self::Markdown,
        Self::Nextjs,
        Self::Nix,
        Self::Npm,
        Self::Php,
        Self::Pnpm,
        Self::Prettier,
        Self::Prisma,
        Self::Python,
        Self::React,
        Self::Ruby,
        Self::Rust,
        Self::Sass,
        Self::Scala,
        Self::Shell,
        Self::Sql,
        Self::Svelte,
        Self::Svg,
        Self::Tailwind,
        Self::Terraform,
        Self::Toml,
        Self::Typescript,
        Self::Vite,
        Self::Vue,
        Self::Yaml,
        Self::Yarn,
        Self::Zig,
    ];

    /// Raw UTF-8 SVG document bytes embedded at compile time.
    pub const fn bytes(self) -> &'static [u8] {
        match self {
            Self::Astro => include_bytes!("../assets/svg/astro.svg"),
            Self::Bun => include_bytes!("../assets/svg/bun.svg"),
            Self::C => include_bytes!("../assets/svg/c.svg"),
            Self::Clojure => include_bytes!("../assets/svg/clojure.svg"),
            Self::CPlusPlus => include_bytes!("../assets/svg/cplusplus.svg"),
            Self::CSharp => include_bytes!("../assets/svg/csharp.svg"),
            Self::Css3 => include_bytes!("../assets/svg/css3.svg"),
            Self::Dart => include_bytes!("../assets/svg/dart.svg"),
            Self::Docker => include_bytes!("../assets/svg/docker.svg"),
            Self::Elixir => include_bytes!("../assets/svg/elixir.svg"),
            Self::Env => include_bytes!("../assets/svg/env.svg"),
            Self::Eslint => include_bytes!("../assets/svg/eslint.svg"),
            Self::Git => include_bytes!("../assets/svg/git.svg"),
            Self::Go => include_bytes!("../assets/svg/go.svg"),
            Self::Graphql => include_bytes!("../assets/svg/graphql.svg"),
            Self::Haskell => include_bytes!("../assets/svg/haskell.svg"),
            Self::Html5 => include_bytes!("../assets/svg/html5.svg"),
            Self::Java => include_bytes!("../assets/svg/java.svg"),
            Self::Javascript => include_bytes!("../assets/svg/javascript.svg"),
            Self::Json => include_bytes!("../assets/svg/json.svg"),
            Self::Kotlin => include_bytes!("../assets/svg/kotlin.svg"),
            Self::Kubernetes => include_bytes!("../assets/svg/kubernetes.svg"),
            Self::Lua => include_bytes!("../assets/svg/lua.svg"),
            Self::Markdown => include_bytes!("../assets/svg/markdown.svg"),
            Self::Nextjs => include_bytes!("../assets/svg/nextjs.svg"),
            Self::Nix => include_bytes!("../assets/svg/nix.svg"),
            Self::Npm => include_bytes!("../assets/svg/npm.svg"),
            Self::Php => include_bytes!("../assets/svg/php.svg"),
            Self::Pnpm => include_bytes!("../assets/svg/pnpm.svg"),
            Self::Prettier => include_bytes!("../assets/svg/prettier.svg"),
            Self::Prisma => include_bytes!("../assets/svg/prisma.svg"),
            Self::Python => include_bytes!("../assets/svg/python.svg"),
            Self::React => include_bytes!("../assets/svg/react.svg"),
            Self::Ruby => include_bytes!("../assets/svg/ruby.svg"),
            Self::Rust => include_bytes!("../assets/svg/rust.svg"),
            Self::Sass => include_bytes!("../assets/svg/sass.svg"),
            Self::Scala => include_bytes!("../assets/svg/scala.svg"),
            Self::Shell => include_bytes!("../assets/svg/shell.svg"),
            Self::Sql => include_bytes!("../assets/svg/sql.svg"),
            Self::Svelte => include_bytes!("../assets/svg/svelte.svg"),
            Self::Svg => include_bytes!("../assets/svg/svg.svg"),
            Self::Tailwind => include_bytes!("../assets/svg/tailwind.svg"),
            Self::Terraform => include_bytes!("../assets/svg/terraform.svg"),
            Self::Toml => include_bytes!("../assets/svg/toml.svg"),
            Self::Typescript => include_bytes!("../assets/svg/typescript.svg"),
            Self::Vite => include_bytes!("../assets/svg/vite.svg"),
            Self::Vue => include_bytes!("../assets/svg/vue.svg"),
            Self::Yaml => include_bytes!("../assets/svg/yaml.svg"),
            Self::Yarn => include_bytes!("../assets/svg/yarn.svg"),
            Self::Zig => include_bytes!("../assets/svg/zig.svg"),
        }
    }
}

/// Embedded monochrome SVG fallback icons tinted at render time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MonoIcon {
    Swift,
    ObjectiveC,
    Build,
    License,
    Podfile,
    Config,
    Text,
    Pdf,
    Table,
    Proto,
    Http,
    Image,
    Media,
    Font,
    Archive,
    Lock,
    Diff,
    File,
}

impl MonoIcon {
    pub const ALL: [Self; 18] = [
        Self::Swift,
        Self::ObjectiveC,
        Self::Build,
        Self::License,
        Self::Podfile,
        Self::Config,
        Self::Text,
        Self::Pdf,
        Self::Table,
        Self::Proto,
        Self::Http,
        Self::Image,
        Self::Media,
        Self::Font,
        Self::Archive,
        Self::Lock,
        Self::Diff,
        Self::File,
    ];

    /// Raw UTF-8 SVG document bytes embedded at compile time.
    pub const fn bytes(self) -> &'static [u8] {
        match self {
            Self::Swift => include_bytes!("../assets/mono/swift.svg"),
            Self::ObjectiveC => include_bytes!("../assets/mono/objective_c.svg"),
            Self::Build => include_bytes!("../assets/mono/build.svg"),
            Self::License => include_bytes!("../assets/mono/license.svg"),
            Self::Podfile => include_bytes!("../assets/mono/podfile.svg"),
            Self::Config => include_bytes!("../assets/mono/config.svg"),
            Self::Text => include_bytes!("../assets/mono/text.svg"),
            Self::Pdf => include_bytes!("../assets/mono/pdf.svg"),
            Self::Table => include_bytes!("../assets/mono/table.svg"),
            Self::Proto => include_bytes!("../assets/mono/proto.svg"),
            Self::Http => include_bytes!("../assets/mono/http.svg"),
            Self::Image => include_bytes!("../assets/mono/image.svg"),
            Self::Media => include_bytes!("../assets/mono/media.svg"),
            Self::Font => include_bytes!("../assets/mono/font.svg"),
            Self::Archive => include_bytes!("../assets/mono/archive.svg"),
            Self::Lock => include_bytes!("../assets/mono/lock.svg"),
            Self::Diff => include_bytes!("../assets/mono/diff.svg"),
            Self::File => include_bytes!("../assets/mono/file.svg"),
        }
    }

    const fn cache_key(self) -> &'static str {
        match self {
            Self::Swift => "__aera_mono_file_icon__swift",
            Self::ObjectiveC => "__aera_mono_file_icon__objective_c",
            Self::Build => "__aera_mono_file_icon__build",
            Self::License => "__aera_mono_file_icon__license",
            Self::Podfile => "__aera_mono_file_icon__podfile",
            Self::Config => "__aera_mono_file_icon__config",
            Self::Text => "__aera_mono_file_icon__text",
            Self::Pdf => "__aera_mono_file_icon__pdf",
            Self::Table => "__aera_mono_file_icon__table",
            Self::Proto => "__aera_mono_file_icon__proto",
            Self::Http => "__aera_mono_file_icon__http",
            Self::Image => "__aera_mono_file_icon__image",
            Self::Media => "__aera_mono_file_icon__media",
            Self::Font => "__aera_mono_file_icon__font",
            Self::Archive => "__aera_mono_file_icon__archive",
            Self::Lock => "__aera_mono_file_icon__lock",
            Self::Diff => "__aera_mono_file_icon__diff",
            Self::File => "__aera_mono_file_icon__file",
        }
    }
}

/// Visual representation for a resolved file icon.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FileIconKind {
    Brand(BrandIcon),
    Mono { icon: MonoIcon, color: Option<Rgba> },
}

/// Resolved icon metadata for a file path or filename.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FileIconSpec {
    pub kind: FileIconKind,
    pub language_name: &'static str,
}

impl FileIconSpec {
    const fn brand(icon: BrandIcon, language_name: &'static str) -> Self {
        Self {
            kind: FileIconKind::Brand(icon),
            language_name,
        }
    }

    const fn mono(icon: MonoIcon, color: Rgba, language_name: &'static str) -> Self {
        Self {
            kind: FileIconKind::Mono {
                icon,
                color: Some(color),
            },
            language_name,
        }
    }

    const fn mono_muted(icon: MonoIcon, language_name: &'static str) -> Self {
        Self {
            kind: FileIconKind::Mono { icon, color: None },
            language_name,
        }
    }
}

fn split_file_name_and_ext(file_path: &str) -> (String, String) {
    let last_component = file_path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(file_path)
        .to_ascii_lowercase();
    let ext = match last_component.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => ext.to_string(),
        _ => String::new(),
    };
    (last_component, ext)
}

/// Resolves the icon asset and display language name for any file path or name.
pub fn resolve_file_icon(file_path: &str) -> FileIconSpec {
    let (file_name, ext) = split_file_name_and_ext(file_path);

    // 1. Exact filename matches
    match file_name.as_str() {
        "dockerfile"
        | "docker-compose.yml"
        | "docker-compose.yaml"
        | ".dockerignore"
        | "containerfile" => return FileIconSpec::brand(BrandIcon::Docker, "Docker"),
        "package.swift" => {
            return FileIconSpec::mono(MonoIcon::Swift, rgb(0xFA7343), "Swift Package");
        }
        "cargo.toml" | "cargo.lock" => return FileIconSpec::brand(BrandIcon::Toml, "Cargo"),
        "package.json" | "package-lock.json" => {
            return FileIconSpec::brand(BrandIcon::Npm, "NPM Package");
        }
        "yarn.lock" | ".yarnrc" | ".yarnrc.yml" => {
            return FileIconSpec::brand(BrandIcon::Yarn, "Yarn Package");
        }
        "pnpm-lock.yaml" | "pnpm-workspace.yaml" | ".pnpmfile.cjs" => {
            return FileIconSpec::brand(BrandIcon::Pnpm, "PNPM Package");
        }
        "bun.lockb" | "bun.lock" | "bunfig.toml" => {
            return FileIconSpec::brand(BrandIcon::Bun, "Bun");
        }
        ".eslintrc" | ".eslintrc.js" | ".eslintrc.cjs" | ".eslintrc.json" | ".eslintrc.yaml"
        | ".eslintrc.yml" | "eslint.config.js" | "eslint.config.mjs" | "eslint.config.cjs"
        | "eslint.config.ts" | ".eslintignore" => {
            return FileIconSpec::brand(BrandIcon::Eslint, "ESLint");
        }
        ".prettierrc"
        | ".prettierrc.json"
        | ".prettierrc.yaml"
        | ".prettierrc.yml"
        | ".prettierrc.js"
        | ".prettierrc.cjs"
        | ".prettierrc.toml"
        | "prettier.config.js"
        | "prettier.config.cjs"
        | "prettier.config.mjs"
        | ".prettierignore" => return FileIconSpec::brand(BrandIcon::Prettier, "Prettier"),
        "vite.config.js" | "vite.config.ts" | "vite.config.mjs" | "vite.config.cjs" => {
            return FileIconSpec::brand(BrandIcon::Vite, "Vite");
        }
        "tailwind.config.js"
        | "tailwind.config.ts"
        | "tailwind.config.cjs"
        | "tailwind.config.mjs" => return FileIconSpec::brand(BrandIcon::Tailwind, "Tailwind CSS"),
        "next.config.js" | "next.config.mjs" | "next.config.ts" => {
            return FileIconSpec::brand(BrandIcon::Nextjs, "Next.js");
        }
        "astro.config.mjs" | "astro.config.ts" | "astro.config.js" | "astro.config.cjs" => {
            return FileIconSpec::brand(BrandIcon::Astro, "Astro");
        }
        "svelte.config.js" | "svelte.config.ts" => {
            return FileIconSpec::brand(BrandIcon::Svelte, "Svelte");
        }
        "schema.prisma" => return FileIconSpec::brand(BrandIcon::Prisma, "Prisma"),
        "makefile" | "gnumakefile" | "justfile" | "rakefile" | "cmakelists.txt" => {
            return FileIconSpec::mono(MonoIcon::Build, rgb(0xE68C33), "Build Config");
        }
        ".gitignore" | ".gitmodules" | ".gitattributes" | ".gitconfig" => {
            return FileIconSpec::brand(BrandIcon::Git, "Git");
        }
        ".env" | ".env.local" | ".env.production" | ".env.development" | ".env.example"
        | ".env.test" => return FileIconSpec::brand(BrandIcon::Env, "Environment"),
        name if name.starts_with(".env.") => {
            return FileIconSpec::brand(BrandIcon::Env, "Environment");
        }
        "readme" | "readme.md" | "readme.txt" => {
            return FileIconSpec::brand(BrandIcon::Markdown, "Readme");
        }
        "license" | "license.md" | "license.txt" | "licence" | "licence.md" | "licence.txt" => {
            return FileIconSpec::mono(MonoIcon::License, rgb(0xFF9F0A), "License");
        }
        "tsconfig.json" | "jsconfig.json" => {
            return FileIconSpec::brand(BrandIcon::Typescript, "TypeScript Config");
        }
        "podfile" | "podfile.lock" => {
            return FileIconSpec::mono(MonoIcon::Podfile, rgb(0xED3321), "CocoaPods");
        }
        "gemfile" | "gemfile.lock" => return FileIconSpec::brand(BrandIcon::Ruby, "RubyGems"),
        "requirements.txt" | "pyproject.toml" | "pipfile" | "pipfile.lock" | "poetry.lock"
        | "setup.py" => return FileIconSpec::brand(BrandIcon::Python, "Python Package"),
        "go.mod" | "go.sum" | "go.work" => {
            return FileIconSpec::brand(BrandIcon::Go, "Go Module");
        }
        "mix.exs" | "mix.lock" => return FileIconSpec::brand(BrandIcon::Elixir, "Elixir Mix"),
        "build.sbt" => return FileIconSpec::brand(BrandIcon::Scala, "SBT"),
        "flake.nix" | "flake.lock" => return FileIconSpec::brand(BrandIcon::Nix, "Nix Flake"),
        "k8s.yaml" | "k8s.yml" | "chart.yaml" | "values.yaml" => {
            return FileIconSpec::brand(BrandIcon::Kubernetes, "Kubernetes");
        }
        _ => {}
    }

    // 2. Extension matches
    match ext.as_str() {
        "ts" | "mts" | "cts" => FileIconSpec::brand(BrandIcon::Typescript, "TypeScript"),
        "tsx" => FileIconSpec::brand(BrandIcon::React, "React TypeScript"),
        "js" | "mjs" | "cjs" => FileIconSpec::brand(BrandIcon::Javascript, "JavaScript"),
        "jsx" => FileIconSpec::brand(BrandIcon::React, "React JavaScript"),
        "swift" => FileIconSpec::mono(MonoIcon::Swift, rgb(0xFA7343), "Swift"),
        "rs" => FileIconSpec::brand(BrandIcon::Rust, "Rust"),
        "py" | "pyi" | "pyw" | "ipynb" => FileIconSpec::brand(BrandIcon::Python, "Python"),
        "go" => FileIconSpec::brand(BrandIcon::Go, "Go"),
        "c" | "h" => FileIconSpec::brand(BrandIcon::C, "C"),
        "cpp" | "hpp" | "cc" | "cxx" | "hxx" | "c++" | "h++" => {
            FileIconSpec::brand(BrandIcon::CPlusPlus, "C++")
        }
        "m" | "mm" => FileIconSpec::mono(MonoIcon::ObjectiveC, rgb(0x428FFF), "Objective-C"),
        "java" | "jar" => FileIconSpec::brand(BrandIcon::Java, "Java"),
        "kt" | "kts" => FileIconSpec::brand(BrandIcon::Kotlin, "Kotlin"),
        "cs" | "csx" | "csproj" | "sln" => FileIconSpec::brand(BrandIcon::CSharp, "C#"),
        "rb" | "erb" | "gemspec" => FileIconSpec::brand(BrandIcon::Ruby, "Ruby"),
        "php" => FileIconSpec::brand(BrandIcon::Php, "PHP"),
        "html" | "htm" => FileIconSpec::brand(BrandIcon::Html5, "HTML"),
        "css" => FileIconSpec::brand(BrandIcon::Css3, "CSS"),
        "scss" | "sass" | "less" => FileIconSpec::brand(BrandIcon::Sass, "CSS"),
        "vue" => FileIconSpec::brand(BrandIcon::Vue, "Vue"),
        "svelte" => FileIconSpec::brand(BrandIcon::Svelte, "Svelte"),
        "astro" => FileIconSpec::brand(BrandIcon::Astro, "Astro"),
        "prisma" => FileIconSpec::brand(BrandIcon::Prisma, "Prisma"),
        "tf" | "tfvars" => FileIconSpec::brand(BrandIcon::Terraform, "Terraform"),
        "ex" | "exs" => FileIconSpec::brand(BrandIcon::Elixir, "Elixir"),
        "scala" | "sc" => FileIconSpec::brand(BrandIcon::Scala, "Scala"),
        "hs" | "lhs" => FileIconSpec::brand(BrandIcon::Haskell, "Haskell"),
        "clj" | "cljs" | "cljc" | "edn" => FileIconSpec::brand(BrandIcon::Clojure, "Clojure"),
        "nix" => FileIconSpec::brand(BrandIcon::Nix, "Nix"),
        "json" | "json5" | "jsonc" => FileIconSpec::brand(BrandIcon::Json, "JSON"),
        "yaml" | "yml" => FileIconSpec::brand(BrandIcon::Yaml, "YAML"),
        "toml" => FileIconSpec::brand(BrandIcon::Toml, "TOML"),
        "xml" | "plist" | "config" | "ini" | "props" => {
            FileIconSpec::mono_muted(MonoIcon::Config, "Config/XML")
        }
        "md" | "markdown" | "mdx" | "rst" => FileIconSpec::brand(BrandIcon::Markdown, "Markdown"),
        "txt" | "text" | "log" => FileIconSpec::mono_muted(MonoIcon::Text, "Plain Text"),
        "sh" | "bash" | "zsh" | "fish" | "command" => {
            FileIconSpec::brand(BrandIcon::Shell, "Shell")
        }
        "sql" | "sqlite" | "db" => FileIconSpec::brand(BrandIcon::Sql, "SQL"),
        "graphql" | "gql" => FileIconSpec::brand(BrandIcon::Graphql, "GraphQL"),
        "dart" => FileIconSpec::brand(BrandIcon::Dart, "Dart"),
        "lua" => FileIconSpec::brand(BrandIcon::Lua, "Lua"),
        "zig" => FileIconSpec::brand(BrandIcon::Zig, "Zig"),
        "svg" => FileIconSpec::brand(BrandIcon::Svg, "SVG"),
        "pdf" => FileIconSpec::mono(MonoIcon::Pdf, rgb(0xFF453A), "PDF"),
        "csv" | "tsv" => FileIconSpec::mono(MonoIcon::Table, rgb(0x30D158), "Spreadsheet"),
        "proto" => FileIconSpec::mono(MonoIcon::Proto, rgb(0x5AC8FA), "Protobuf"),
        "http" | "rest" => FileIconSpec::mono(MonoIcon::Http, rgb(0x5AC8FA), "HTTP"),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "ico" | "icns" | "bmp" | "tiff" => {
            FileIconSpec::mono(MonoIcon::Image, rgb(0xBF5AF2), "Image")
        }
        "mp3" | "wav" | "ogg" | "flac" | "mp4" | "m4v" | "m4a" | "aac" | "aiff" | "aif" | "caf"
        | "opus" | "mov" | "mkv" | "avi" | "webm" | "mpeg" | "mpg" | "ogv" | "3gp" => {
            FileIconSpec::mono(MonoIcon::Media, rgb(0xFF453A), "Media")
        }
        "ttf" | "otf" | "woff" | "woff2" | "eot" => {
            FileIconSpec::mono(MonoIcon::Font, rgb(0xAC8E68), "Font")
        }
        "zip" | "tar" | "gz" | "7z" | "rar" | "dmg" | "pkg" => {
            FileIconSpec::mono(MonoIcon::Archive, rgb(0xFF9F0A), "Archive")
        }
        "lock" => FileIconSpec::mono_muted(MonoIcon::Lock, "Lockfile"),
        "diff" | "patch" => FileIconSpec::mono(MonoIcon::Diff, rgb(0x5AC8FA), "Diff"),
        _ => FileIconSpec::mono_muted(MonoIcon::File, "Plain Text"),
    }
}

/// Returns the human-readable language or file type label for a path.
pub fn file_icon_language_name(file_path: &str) -> &'static str {
    resolve_file_icon(file_path).language_name
}

type RenderCache = Mutex<HashMap<(BrandIcon, i32), Arc<RenderImage>>>;

static RENDER_CACHE: LazyLock<RenderCache> = LazyLock::new(|| Mutex::new(HashMap::new()));

#[allow(clippy::cast_possible_truncation)]
fn target_device_px(logical_size: f32, scale_factor: f32) -> i32 {
    (logical_size * scale_factor).ceil().clamp(1.0, 512.0) as i32
}

const MAX_RENDER_CACHE_ENTRIES: usize = 256;

fn cached_render_image(
    icon: BrandIcon,
    target_px: i32,
    cx: &mut App,
) -> Result<Arc<RenderImage>, ImageCacheError> {
    if let Ok(guard) = RENDER_CACHE.lock()
        && let Some(cached) = guard.get(&(icon, target_px))
    {
        return Ok(Arc::clone(cached));
    }

    let renderer = cx.svg_renderer();
    let parsed = renderer
        .parse_svg(icon.bytes())
        .map_err(|err| ImageCacheError::Asset(SharedString::from(err.to_string())))?;
    let size = Size::new(DevicePixels(target_px), DevicePixels(target_px));
    let image = renderer
        .render_parsed(&parsed, SvgSize::ExactSize(size))
        .map_err(|err| ImageCacheError::Asset(SharedString::from(err.to_string())))?;

    if let Ok(mut guard) = RENDER_CACHE.lock() {
        if guard.len() >= MAX_RENDER_CACHE_ENTRIES {
            guard.clear();
        }
        guard.insert((icon, target_px), Arc::clone(&image));
    }
    Ok(image)
}

static ICON_SCALE_BITS: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(1.0_f32.to_bits());

/// Sets the global scale multiplier applied by [`render_file_icon`] (icon size × UI zoom).
pub fn set_icon_scale(scale: f32) {
    let sanitized = if scale.is_finite() && scale > 0.0 {
        scale.clamp(0.4, 4.0)
    } else {
        1.0
    };
    let next_bits = sanitized.to_bits();
    let prev_bits = ICON_SCALE_BITS.swap(next_bits, std::sync::atomic::Ordering::Relaxed);
    if prev_bits != next_bits
        && let Ok(mut guard) = RENDER_CACHE.lock()
    {
        guard.clear();
    }
}

/// Returns the active icon scale multiplier (`1.0` at default icon size and 100% zoom).
#[must_use]
#[inline]
pub fn icon_scale() -> f32 {
    let scale = f32::from_bits(ICON_SCALE_BITS.load(std::sync::atomic::Ordering::Relaxed));
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

/// Renders a crisp language/file-type icon element for the given path or filename.
///
/// Sizes scale automatically with [`icon_scale`].
pub fn render_file_icon(file_path_or_name: &str, size: f32, default_color: Rgba) -> AnyElement {
    let spec = resolve_file_icon(file_path_or_name);
    let scaled_size = size * icon_scale();
    let icon_dim = gpui::px(scaled_size);
    match spec.kind {
        FileIconKind::Brand(brand) => {
            let source = ImageSource::Custom(Arc::new(move |window, cx| {
                let target_px = target_device_px(scaled_size, window.scale_factor());
                Some(cached_render_image(brand, target_px, cx))
            }));
            img(source)
                .size(icon_dim)
                .flex_shrink_0()
                .object_fit(ObjectFit::Contain)
                .with_fallback(move || {
                    svg()
                        .data(MonoIcon::File.bytes())
                        .size(icon_dim)
                        .flex_shrink_0()
                        .text_color(default_color)
                        .into_any_element()
                })
                .into_any_element()
        }
        FileIconKind::Mono { icon, color } => svg()
            .data(icon.bytes())
            .size(icon_dim)
            .flex_shrink_0()
            .text_color(color.unwrap_or(default_color))
            .into_any_element(),
    }
}

/// Paints a file icon directly into the active window during custom element `paint`.
pub fn paint_file_icon(
    file_path_or_name: &str,
    bounds: Bounds<Pixels>,
    alpha: f32,
    default_color: Rgba,
    fade_bg: Option<Rgba>,
    window: &mut Window,
    cx: &mut App,
) {
    if alpha <= 0.01 {
        return;
    }

    let spec = resolve_file_icon(file_path_or_name);
    match spec.kind {
        FileIconKind::Brand(brand) => {
            let max_dim = f32::from(bounds.size.width).max(f32::from(bounds.size.height));
            let target_px = target_device_px(max_dim, window.scale_factor());
            if let Ok(image) = cached_render_image(brand, target_px, cx) {
                let _ = window.paint_image(bounds, bounds, Corners::default(), image, 0, false);
                if alpha < 0.99
                    && let Some(bg) = fade_bg
                {
                    let mask = Hsla::from(bg).opacity(1.0 - alpha);
                    window.paint_quad(fill(bounds, mask));
                }
                return;
            }
            let mut fallback = Hsla::from(default_color);
            fallback.a *= alpha;
            let _ = window.paint_svg(
                bounds,
                SharedString::from(MonoIcon::File.cache_key()),
                Some(MonoIcon::File.bytes()),
                TransformationMatrix::default(),
                fallback,
                cx,
            );
        }
        FileIconKind::Mono { icon, color } => {
            let mut tint = Hsla::from(color.unwrap_or(default_color));
            tint.a *= alpha;
            let _ = window.paint_svg(
                bounds,
                SharedString::from(icon.cache_key()),
                Some(icon.bytes()),
                TransformationMatrix::default(),
                tint,
                cx,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{ParentElement as _, size};

    #[test]
    fn resolves_exact_filenames_case_insensitively() {
        assert_eq!(
            resolve_file_icon("Dockerfile").kind,
            FileIconKind::Brand(BrandIcon::Docker)
        );
        assert_eq!(
            resolve_file_icon("/repo/docker-compose.YAML").kind,
            FileIconKind::Brand(BrandIcon::Docker)
        );
        assert_eq!(
            resolve_file_icon("Cargo.toml").kind,
            FileIconKind::Brand(BrandIcon::Toml)
        );
        assert_eq!(
            resolve_file_icon("package.json").kind,
            FileIconKind::Brand(BrandIcon::Npm)
        );
        assert_eq!(
            resolve_file_icon("pnpm-workspace.yaml").kind,
            FileIconKind::Brand(BrandIcon::Pnpm)
        );
        assert_eq!(
            resolve_file_icon("tsconfig.json").kind,
            FileIconKind::Brand(BrandIcon::Typescript)
        );
        assert_eq!(
            resolve_file_icon("vite.config.ts").kind,
            FileIconKind::Brand(BrandIcon::Vite)
        );
        assert_eq!(
            resolve_file_icon("tailwind.config.mjs").kind,
            FileIconKind::Brand(BrandIcon::Tailwind)
        );
        assert_eq!(
            resolve_file_icon("next.config.mjs").kind,
            FileIconKind::Brand(BrandIcon::Nextjs)
        );
        assert_eq!(
            resolve_file_icon(".gitignore").kind,
            FileIconKind::Brand(BrandIcon::Git)
        );
        assert_eq!(
            resolve_file_icon(".env.local").kind,
            FileIconKind::Brand(BrandIcon::Env)
        );
        assert_eq!(
            resolve_file_icon(".env.staging").kind,
            FileIconKind::Brand(BrandIcon::Env)
        );
        assert_eq!(
            resolve_file_icon("go.mod").kind,
            FileIconKind::Brand(BrandIcon::Go)
        );
        assert_eq!(
            resolve_file_icon("flake.nix").kind,
            FileIconKind::Brand(BrandIcon::Nix)
        );
        assert_eq!(
            resolve_file_icon("Package.swift").kind,
            FileIconKind::Mono {
                icon: MonoIcon::Swift,
                color: Some(rgb(0xFA7343))
            }
        );
        assert_eq!(
            resolve_file_icon("Makefile").kind,
            FileIconKind::Mono {
                icon: MonoIcon::Build,
                color: Some(rgb(0xE68C33))
            }
        );
        assert_eq!(
            resolve_file_icon("LICENSE").kind,
            FileIconKind::Mono {
                icon: MonoIcon::License,
                color: Some(rgb(0xFF9F0A))
            }
        );
    }

    #[test]
    fn resolves_extensions_for_languages_and_assets() {
        assert_eq!(
            resolve_file_icon("src/main.rs").kind,
            FileIconKind::Brand(BrandIcon::Rust)
        );
        assert_eq!(
            resolve_file_icon("src/App.tsx").kind,
            FileIconKind::Brand(BrandIcon::React)
        );
        assert_eq!(
            resolve_file_icon("src/index.ts").kind,
            FileIconKind::Brand(BrandIcon::Typescript)
        );
        assert_eq!(
            resolve_file_icon("scripts/build.py").kind,
            FileIconKind::Brand(BrandIcon::Python)
        );
        assert_eq!(
            resolve_file_icon("Sources/View.swift").kind,
            FileIconKind::Mono {
                icon: MonoIcon::Swift,
                color: Some(rgb(0xFA7343))
            }
        );
        assert_eq!(
            resolve_file_icon("engine/core.cpp").kind,
            FileIconKind::Brand(BrandIcon::CPlusPlus)
        );
        assert_eq!(
            resolve_file_icon("styles/theme.scss").kind,
            FileIconKind::Brand(BrandIcon::Sass)
        );
        assert_eq!(
            resolve_file_icon("logo.svg").kind,
            FileIconKind::Brand(BrandIcon::Svg)
        );
        assert_eq!(
            resolve_file_icon("photo.png").kind,
            FileIconKind::Mono {
                icon: MonoIcon::Image,
                color: Some(rgb(0xBF5AF2))
            }
        );
        assert_eq!(
            resolve_file_icon("unknown_binary").kind,
            FileIconKind::Mono {
                icon: MonoIcon::File,
                color: None
            }
        );
    }

    #[test]
    fn all_embedded_svgs_are_valid_utf8_svg_documents() {
        for icon in BrandIcon::ALL {
            let text = std::str::from_utf8(icon.bytes()).expect("brand SVG is UTF-8");
            assert!(text.contains("<svg"), "{icon:?} missing <svg");
        }
        for icon in MonoIcon::ALL {
            let text = std::str::from_utf8(icon.bytes()).expect("mono SVG is UTF-8");
            assert!(text.contains("<svg"), "{icon:?} missing <svg");
        }
    }

    #[gpui::test]
    fn all_brand_and_mono_svgs_parse_and_rasterize_in_gpui(cx: &mut gpui::TestAppContext) {
        let renderer = cx.update(|cx| cx.svg_renderer());
        for icon in BrandIcon::ALL {
            let parsed = renderer
                .parse_svg(icon.bytes())
                .unwrap_or_else(|e| panic!("failed to parse {icon:?}: {e}"));
            let raster = renderer
                .render_parsed(
                    &parsed,
                    SvgSize::ExactSize(Size::new(DevicePixels(28), DevicePixels(28))),
                )
                .unwrap_or_else(|e| panic!("failed to rasterize {icon:?}: {e}"));
            assert_eq!(
                raster.size(0),
                Size::new(DevicePixels(28), DevicePixels(28))
            );
        }
        for icon in MonoIcon::ALL {
            let parsed = renderer
                .parse_svg(icon.bytes())
                .unwrap_or_else(|e| panic!("failed to parse {icon:?}: {e}"));
            let raster = renderer
                .render_parsed(
                    &parsed,
                    SvgSize::ExactSize(Size::new(DevicePixels(28), DevicePixels(28))),
                )
                .unwrap_or_else(|e| panic!("failed to rasterize {icon:?}: {e}"));
            assert_eq!(
                raster.size(0),
                Size::new(DevicePixels(28), DevicePixels(28))
            );
        }
    }

    struct IconSmokeView;

    impl gpui::Render for IconSmokeView {
        fn render(
            &mut self,
            _window: &mut Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            gpui::div()
                .flex()
                .gap(gpui::px(4.0))
                .child(render_file_icon("src/main.rs", 14.0, rgb(0xcccccc)))
                .child(render_file_icon("App.tsx", 14.0, rgb(0xcccccc)))
                .child(render_file_icon("Package.swift", 14.0, rgb(0xcccccc)))
                .child(render_file_icon("README.md", 14.0, rgb(0xcccccc)))
                .child(render_file_icon("unknown.bin", 14.0, rgb(0xcccccc)))
                .child(gpui::canvas(
                    |_, _, _| {},
                    |bounds, (), window, cx| {
                        let icon_bounds =
                            Bounds::new(bounds.origin, size(gpui::px(13.0), gpui::px(13.0)));
                        paint_file_icon(
                            "Cargo.toml",
                            icon_bounds,
                            0.5,
                            rgb(0xcccccc),
                            Some(rgb(0x141414)),
                            window,
                            cx,
                        );
                        paint_file_icon(
                            "View.swift",
                            icon_bounds,
                            1.0,
                            rgb(0xcccccc),
                            None,
                            window,
                            cx,
                        );
                    },
                ))
        }
    }

    #[gpui::test]
    fn render_and_paint_file_icons_smoke_test(cx: &mut gpui::TestAppContext) {
        let _window = cx.add_window(|_, _| IconSmokeView);
        cx.run_until_parked();
        let guard = RENDER_CACHE.lock().expect("cache lock");
        assert!(guard.contains_key(&(BrandIcon::Rust, 14)) || !guard.is_empty());
    }
}
