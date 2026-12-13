use std::path::Path;
use std::process::Command;

const ROOT_MANIFEST: &str = include_str!("../../Cargo.toml");

fn parse_package_version(manifest: &str) -> Option<&str> {
    let mut in_package = false;
    for raw_line in manifest.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_package = line == "[package]";
            continue;
        }
        if in_package && let Some(rest) = line.strip_prefix("version") {
            let rest = rest.trim_start();
            if let Some(after_eq) = rest.strip_prefix('=') {
                let val = after_eq.trim().trim_matches('"');
                if !val.is_empty() {
                    return Some(val);
                }
            }
        }
    }
    None
}

fn resolve_git_dir(repo_root: &Path) -> Option<std::path::PathBuf> {
    let dot_git = repo_root.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    if dot_git.is_file()
        && let Ok(contents) = std::fs::read_to_string(&dot_git)
        && let Some(raw) = contents.trim().strip_prefix("gitdir:")
    {
        let git_dir = Path::new(raw.trim());
        return Some(if git_dir.is_absolute() {
            git_dir.to_path_buf()
        } else {
            repo_root.join(git_dir)
        });
    }
    None
}

fn resolve_git_common_dir(git_dir: &Path) -> std::path::PathBuf {
    let commondir_file = git_dir.join("commondir");
    if let Ok(contents) = std::fs::read_to_string(&commondir_file) {
        let rel = contents.trim();
        if !rel.is_empty() {
            let p = Path::new(rel);
            return if p.is_absolute() {
                p.to_path_buf()
            } else {
                git_dir.join(p)
            };
        }
    }
    git_dir.to_path_buf()
}

fn emit_git_rerun_hints(repo_root: &Path) {
    let Some(git_dir) = resolve_git_dir(repo_root) else {
        return;
    };
    let head_path = git_dir.join("HEAD");
    if !head_path.is_file() {
        return;
    }
    println!("cargo:rerun-if-changed={}", head_path.display());
    if let Ok(head_contents) = std::fs::read_to_string(&head_path)
        && let Some(ref_rel) = head_contents.trim().strip_prefix("ref: ")
    {
        let common_dir = resolve_git_common_dir(&git_dir);
        let ref_path = git_dir.join(ref_rel);
        let common_ref_path = common_dir.join(ref_rel);
        if ref_path.exists() {
            println!("cargo:rerun-if-changed={}", ref_path.display());
        } else if common_ref_path.exists() {
            println!("cargo:rerun-if-changed={}", common_ref_path.display());
        } else {
            let packed_refs = common_dir.join("packed-refs");
            if packed_refs.exists() {
                println!("cargo:rerun-if-changed={}", packed_refs.display());
            }
        }
    }
}

fn read_git_short_sha(repo_root: &Path) -> Option<String> {
    let output = Command::new("git")
        .args(["rev-parse", "--short=12", "HEAD"])
        .current_dir(repo_root)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let sha = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!sha.is_empty()).then_some(sha)
}

fn main() {
    println!("cargo:rerun-if-changed=../../Cargo.toml");
    println!("cargo:rerun-if-env-changed=AERA_REMOTE_VERSION");

    let fallback_pkg_ver = option_env!("CARGO_PKG_VERSION").unwrap_or("0.0.1");
    let app_version = parse_package_version(ROOT_MANIFEST).unwrap_or(fallback_pkg_ver);
    println!("cargo:rustc-env=AERA_APP_VERSION={app_version}");

    let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR").map(std::path::PathBuf::from);
    let repo_root = manifest_dir
        .as_deref()
        .and_then(Path::parent)
        .and_then(Path::parent);

    if let Some(root) = repo_root {
        emit_git_rerun_hints(root);
    }

    let daemon_version = if let Ok(explicit) = std::env::var("AERA_REMOTE_VERSION")
        && !explicit.trim().is_empty()
    {
        explicit.trim().to_string()
    } else if let Some(sha) = repo_root.and_then(read_git_short_sha) {
        format!("{app_version}+{sha}")
    } else {
        app_version.to_string()
    };

    println!("cargo:rustc-env=AERA_DAEMON_VERSION={daemon_version}");
}
