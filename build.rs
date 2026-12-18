//! Build script for `aera`: embeds the Windows application icon, version metadata,
//! and configures an 8 MiB main-thread stack on Windows targets.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_env == "msvc" {
        // Match macOS/Linux default 8 MiB stack size so deep GPUI layouts never overflow.
        println!("cargo:rustc-link-arg=/stack:{}", 8 * 1024 * 1024);
    } else if target_env == "gnu" {
        println!("cargo:rustc-link-arg=-Wl,--stack,{}", 8 * 1024 * 1024);
    }

    embed_windows_resources();
}

fn embed_windows_resources() {
    let manifest_dir = std::path::PathBuf::from(
        std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string()),
    );
    let icon_path = manifest_dir.join("assets").join("AppIcon.ico");
    println!("cargo:rerun-if-changed={}", icon_path.display());
    if !icon_path.is_file() {
        return;
    }

    let pkg_version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_string());
    let mut parts = pkg_version
        .split(['.', '-'])
        .filter_map(|p| p.parse::<u16>().ok());
    let major = parts.next().unwrap_or(0);
    let minor = parts.next().unwrap_or(0);
    let patch = parts.next().unwrap_or(0);
    let file_version = format!("{major},{minor},{patch},0");

    let icon_escaped = icon_path.to_string_lossy().replace('\\', "\\\\");
    let rc_content = format!(
        r#"#pragma code_page(65001)
1 ICON "{icon_escaped}"

1 VERSIONINFO
FILEVERSION {file_version}
PRODUCTVERSION {file_version}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "FileDescription", "Aera\0"
            VALUE "FileVersion", "{pkg_version}\0"
            VALUE "ProductName", "Aera\0"
            VALUE "ProductVersion", "{pkg_version}\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
    );

    let Ok(out_dir) = std::env::var("OUT_DIR") else {
        return;
    };
    let rc_path = std::path::PathBuf::from(out_dir).join("aera_windows.rc");
    if std::fs::write(&rc_path, rc_content).is_err() {
        return;
    }

    let _ = embed_resource::compile(&rc_path, embed_resource::NONE).manifest_optional();
}
