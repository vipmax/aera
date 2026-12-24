//! Pure local filesystem operations for the Files panel:
//! creating files/folders, renaming, moving (drag-and-drop), importing external
//! files, and safely moving items to the OS Trash / Recycle Bin.

use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::ops::Range;
use std::path::{Component, Path, PathBuf};

/// Structured error returned by local file-manager operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileOpError {
    EmptyName,
    InvalidName(String),
    AlreadyExists(String),
    InvalidMove(String),
    Io(String),
}

impl fmt::Display for FileOpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyName => write!(f, "Name cannot be empty"),
            Self::InvalidName(msg) | Self::InvalidMove(msg) | Self::Io(msg) => {
                write!(f, "{msg}")
            }
            Self::AlreadyExists(name) => write!(f, "“{name}” already exists"),
        }
    }
}

impl std::error::Error for FileOpError {}

/// Returns the UTF-8 byte range that should be pre-selected when starting an
/// inline rename of `name`.
///
/// For files with an extension (e.g. `report.md`), selects only the stem
/// (`report`). For folders and dotfiles (e.g. `.gitignore`), selects the whole
/// name.
#[must_use]
pub fn rename_selection_range(name: &str, is_dir: bool) -> Range<usize> {
    if is_dir {
        return 0..name.len();
    }
    match name.rfind('.') {
        Some(dot_idx) if dot_idx > 0 => 0..dot_idx,
        _ => 0..name.len(),
    }
}

fn validate_segment(segment: &str) -> Result<&str, FileOpError> {
    if segment.is_empty() {
        return Err(FileOpError::EmptyName);
    }
    if segment == "." || segment == ".." {
        return Err(FileOpError::InvalidName(
            "Name cannot be “.” or “..”".to_string(),
        ));
    }
    if segment.contains('\0') {
        return Err(FileOpError::InvalidName(
            "Name contains an invalid character".to_string(),
        ));
    }
    #[cfg(target_os = "windows")]
    if segment
        .chars()
        .any(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') || c.is_control())
        || segment.ends_with('.')
        || is_windows_reserved_name(segment)
    {
        return Err(FileOpError::InvalidName(
            "Name is not allowed on Windows".to_string(),
        ));
    }
    Ok(segment)
}

#[cfg(any(target_os = "windows", test))]
fn is_windows_reserved_name(segment: &str) -> bool {
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    let stem = segment.split('.').next().unwrap_or(segment);
    RESERVED
        .iter()
        .any(|reserved| stem.eq_ignore_ascii_case(reserved))
}

/// Validates a single filename or folder name (used for Rename).
pub fn validate_single_name(raw: &str) -> Result<&str, FileOpError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(FileOpError::EmptyName);
    }
    if trimmed.contains('/') || trimmed.contains('\\') {
        return Err(FileOpError::InvalidName(
            "Name cannot contain path separators".to_string(),
        ));
    }
    validate_segment(trimmed)
}

/// Validates a relative file/folder path (allows nested creation like `notes/todo.md`).
pub fn validate_relative_subpath(raw: &str) -> Result<PathBuf, FileOpError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(FileOpError::EmptyName);
    }
    if trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return Err(FileOpError::InvalidName(
            "Path must be relative to the target folder".to_string(),
        ));
    }
    // Reject Windows drive prefixes like `C:...` on all platforms to avoid ambiguity.
    if trimmed.len() >= 2
        && trimmed.as_bytes()[0].is_ascii_alphabetic()
        && trimmed.as_bytes()[1] == b':'
    {
        return Err(FileOpError::InvalidName(
            "Path must be relative to the target folder".to_string(),
        ));
    }

    let mut out = PathBuf::new();
    for segment in trimmed.split(['/', '\\']) {
        let valid = validate_segment(segment)?;
        out.push(valid);
    }
    if out.as_os_str().is_empty() {
        return Err(FileOpError::EmptyName);
    }
    Ok(out)
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp);
                }
            }
            other => out.push(other),
        }
    }
    out
}

fn same_path_on_disk(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if let (Ok(ma), Ok(mb)) = (fs::symlink_metadata(a), fs::symlink_metadata(b)) {
            return ma.dev() == mb.dev() && ma.ino() == mb.ino();
        }
        false
    }
    #[cfg(not(unix))]
    {
        aera_ui::canonicalize_path(a)
            .ok()
            .zip(aera_ui::canonicalize_path(b).ok())
            .is_some_and(|(ca, cb)| ca == cb)
    }
}

/// Creates a new empty file inside `parent_dir` (creating intermediate folders if `raw_name`
/// contains `/`). Fails if the target already exists.
pub fn create_file(parent_dir: &Path, raw_name: &str) -> Result<PathBuf, FileOpError> {
    let rel = validate_relative_subpath(raw_name)?;
    let target = parent_dir.join(&rel);
    if fs::symlink_metadata(&target).is_ok() {
        return Err(FileOpError::AlreadyExists(
            rel.to_string_lossy().into_owned(),
        ));
    }
    if let Some(parent) = target.parent()
        && parent != parent_dir
    {
        fs::create_dir_all(parent).map_err(|e| FileOpError::Io(e.to_string()))?;
    }
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&target)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                FileOpError::AlreadyExists(rel.to_string_lossy().into_owned())
            } else {
                FileOpError::Io(e.to_string())
            }
        })?;
    Ok(target)
}

/// Creates a new folder inside `parent_dir` (supporting nested paths like `docs/drafts`).
/// Fails if the target already exists.
pub fn create_folder(parent_dir: &Path, raw_name: &str) -> Result<PathBuf, FileOpError> {
    let rel = validate_relative_subpath(raw_name)?;
    let target = parent_dir.join(&rel);
    if fs::symlink_metadata(&target).is_ok() {
        return Err(FileOpError::AlreadyExists(
            rel.to_string_lossy().into_owned(),
        ));
    }
    fs::create_dir_all(&target).map_err(|e| FileOpError::Io(e.to_string()))?;
    Ok(target)
}

/// Renames `path` in-place to `raw_new_name`. Supports case-only renames on
/// case-insensitive filesystems while refusing to overwrite a distinct entry.
pub fn rename_entry(path: &Path, raw_new_name: &str) -> Result<PathBuf, FileOpError> {
    let new_name = validate_single_name(raw_new_name)?;
    let parent = path
        .parent()
        .ok_or_else(|| FileOpError::Io("Cannot rename root path".to_string()))?;
    let old_name = path.file_name().and_then(OsStr::to_str).unwrap_or_default();
    if old_name == new_name {
        return Ok(path.to_path_buf());
    }
    let dest = parent.join(new_name);
    if fs::symlink_metadata(&dest).is_ok() {
        let is_case_only_same_entry =
            old_name.eq_ignore_ascii_case(new_name) && same_path_on_disk(path, &dest);
        if !is_case_only_same_entry {
            return Err(FileOpError::AlreadyExists(new_name.to_string()));
        }
    }
    fs::rename(path, &dest).map_err(|e| FileOpError::Io(e.to_string()))?;
    Ok(dest)
}

/// Fast, zero-allocation, zero-syscall move eligibility check for UI drag-hover paths
/// where `source` and `target_dir` already come from normalized tree entries.
#[inline]
#[must_use]
pub fn can_move_entry_fast(source: &Path, target_dir: &Path) -> bool {
    source != target_dir && source.parent() != Some(target_dir) && !target_dir.starts_with(source)
}

/// Returns `true` when `source` can be moved into `target_dir`.
///
/// Rejects dropping an entry onto itself, onto its current parent directory,
/// or moving a folder into one of its own descendants (including through symlinks).
#[must_use]
pub fn can_move_entry(source: &Path, target_dir: &Path) -> bool {
    if !can_move_entry_fast(source, target_dir) {
        return false;
    }
    let src = normalize_lexical(source);
    let dst = normalize_lexical(target_dir);
    if !can_move_entry_fast(&src, &dst) {
        return false;
    }
    if let (Ok(c_src), Ok(c_dst)) = (
        aera_ui::canonicalize_path(source),
        aera_ui::canonicalize_path(target_dir),
    ) && !can_move_entry_fast(&c_src, &c_dst)
    {
        return false;
    }
    true
}

/// Moves `source` into `target_dir`, refusing to overwrite an existing item with the same name.
pub fn move_entry(source: &Path, target_dir: &Path) -> Result<PathBuf, FileOpError> {
    if !can_move_entry(source, target_dir) {
        return Err(FileOpError::InvalidMove(
            "Cannot move an item into itself or the same folder".to_string(),
        ));
    }
    if !target_dir.is_dir() {
        return Err(FileOpError::InvalidMove(
            "Drop target is not a folder".to_string(),
        ));
    }
    let file_name = source
        .file_name()
        .ok_or_else(|| FileOpError::InvalidMove("Invalid source path".to_string()))?;
    let dest = target_dir.join(file_name);
    if fs::symlink_metadata(&dest).is_ok() {
        return Err(FileOpError::AlreadyExists(
            file_name.to_string_lossy().into_owned(),
        ));
    }
    match fs::rename(source, &dest) {
        Ok(()) => Ok(dest),
        Err(err) => {
            // Cross-device rename fallback (e.g. EXDEV): copy first, then remove original.
            if copy_path_recursive(source, &dest).is_ok() {
                let remove_res = if source.is_dir() {
                    fs::remove_dir_all(source)
                } else {
                    fs::remove_file(source)
                };
                if let Err(rem_err) = remove_res {
                    return Err(FileOpError::Io(rem_err.to_string()));
                }
                Ok(dest)
            } else {
                let _ = if dest.is_dir() {
                    fs::remove_dir_all(&dest)
                } else {
                    fs::remove_file(&dest)
                };
                Err(FileOpError::Io(err.to_string()))
            }
        }
    }
}

/// Splits `name` into `(stem, extension_with_dot)` for generating non-colliding copy names.
fn split_copy_name(name: &str, is_dir: bool) -> (&str, &str) {
    if is_dir {
        return (name, "");
    }
    match name.rfind('.') {
        Some(dot_idx) if dot_idx > 0 => (&name[..dot_idx], &name[dot_idx..]),
        _ => (name, ""),
    }
}

/// Computes a non-colliding destination path inside `target_dir` (e.g. `notes.md`,
/// `notes copy.md`, `notes copy 2.md`).
#[must_use]
pub fn unique_copy_destination(target_dir: &Path, name: &str, is_dir: bool) -> PathBuf {
    let direct = target_dir.join(name);
    if fs::symlink_metadata(&direct).is_err() {
        return direct;
    }
    let (stem, ext) = split_copy_name(name, is_dir);
    let first_copy = target_dir.join(format!("{stem} copy{ext}"));
    if fs::symlink_metadata(&first_copy).is_err() {
        return first_copy;
    }
    for n in 2usize..10_000 {
        let candidate = target_dir.join(format!("{stem} copy {n}{ext}"));
        if fs::symlink_metadata(&candidate).is_err() {
            return candidate;
        }
    }
    target_dir.join(format!("{stem} copy-{}{ext}", std::process::id()))
}

fn copy_path_recursive(source: &Path, dest: &Path) -> Result<(), FileOpError> {
    let meta = fs::symlink_metadata(source).map_err(|e| FileOpError::Io(e.to_string()))?;
    if meta.file_type().is_symlink() {
        let target = fs::read_link(source).map_err(|e| FileOpError::Io(e.to_string()))?;
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&target, dest)
                .map_err(|e| FileOpError::Io(e.to_string()))?;
        }
        #[cfg(windows)]
        {
            if source.is_dir() {
                std::os::windows::fs::symlink_dir(&target, dest)
                    .map_err(|e| FileOpError::Io(e.to_string()))?;
            } else {
                std::os::windows::fs::symlink_file(&target, dest)
                    .map_err(|e| FileOpError::Io(e.to_string()))?;
            }
        }
        return Ok(());
    }
    if meta.is_dir() {
        fs::create_dir_all(dest).map_err(|e| FileOpError::Io(e.to_string()))?;
        for entry in fs::read_dir(source).map_err(|e| FileOpError::Io(e.to_string()))? {
            let entry = entry.map_err(|e| FileOpError::Io(e.to_string()))?;
            let child_dest = dest.join(entry.file_name());
            copy_path_recursive(&entry.path(), &child_dest)?;
        }
        return Ok(());
    }
    fs::copy(source, dest).map_err(|e| FileOpError::Io(e.to_string()))?;
    Ok(())
}

/// Copies external files/folders (e.g. dragged from Finder/Explorer) into `target_dir`,
/// automatically choosing non-colliding copy names when a file with the same name exists.
pub fn copy_external_entries(
    sources: &[PathBuf],
    target_dir: &Path,
) -> Result<Vec<PathBuf>, FileOpError> {
    if !target_dir.is_dir() {
        return Err(FileOpError::InvalidMove(
            "Drop target is not a folder".to_string(),
        ));
    }
    let norm_target = normalize_lexical(target_dir);
    let canon_target = aera_ui::canonicalize_path(target_dir).ok();
    let mut created = Vec::new();
    for source in sources {
        let norm_source = normalize_lexical(source);
        if norm_target.starts_with(&norm_source) {
            return Err(FileOpError::InvalidMove(
                "Cannot copy a folder into itself".to_string(),
            ));
        }
        if let (Some(c_target), Ok(c_source)) = (&canon_target, aera_ui::canonicalize_path(source))
            && c_target.starts_with(&c_source)
        {
            return Err(FileOpError::InvalidMove(
                "Cannot copy a folder into itself".to_string(),
            ));
        }
        let Some(name) = source.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        let is_dir = fs::symlink_metadata(source).is_ok_and(|m| m.is_dir());
        let dest = unique_copy_destination(target_dir, &name, is_dir);
        copy_path_recursive(source, &dest)?;
        created.push(dest);
    }
    Ok(created)
}

/// Moves `path` to the OS Trash / Recycle Bin. Never falls back to permanent deletion.
pub fn move_to_trash(path: &Path) -> Result<(), FileOpError> {
    if fs::symlink_metadata(path).is_err() {
        return Err(FileOpError::Io(
            "File or folder no longer exists".to_string(),
        ));
    }
    move_to_trash_platform(path)
}

#[cfg(target_os = "macos")]
fn move_to_trash_platform(path: &Path) -> Result<(), FileOpError> {
    use std::process::Command;

    match Command::new("/usr/bin/trash").arg(path).output() {
        Ok(out) if out.status.success() => return Ok(()),
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            // Fall through to ~/.Trash only if the binary failed to spawn; otherwise report error.
            if !stderr.is_empty() {
                return Err(FileOpError::Io(stderr));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(FileOpError::Io(err.to_string())),
    }

    // Fallback for macOS < 14 where `/usr/bin/trash` is absent: move into `$HOME/.Trash`.
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| FileOpError::Io("Could not locate Trash folder".to_string()))?;
    move_to_trash_directory(path, &home.join(".Trash")).map(|_| ())
}

#[cfg(target_os = "linux")]
fn move_to_trash_platform(path: &Path) -> Result<(), FileOpError> {
    use std::process::Command;

    match Command::new("gio")
        .arg("trash")
        .arg("--")
        .arg(path)
        .output()
    {
        Ok(out) if out.status.success() => return Ok(()),
        Ok(_) | Err(_) => {}
    }

    let trash_root = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(|v| PathBuf::from(v).join("Trash"))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share/Trash")))
        .ok_or_else(|| FileOpError::Io("Could not locate Trash directory".to_string()))?;

    move_to_xdg_trash(path, &trash_root).map(|_| ())
}

#[cfg(target_os = "windows")]
fn move_to_trash_platform(path: &Path) -> Result<(), FileOpError> {
    use std::process::Command;

    let clean_path = aera_ui::canonicalize_path(path).unwrap_or_else(|_| path.to_path_buf());
    let is_dir = fs::symlink_metadata(&clean_path).is_ok_and(|m| m.is_dir());
    let script = if is_dir {
        "Add-Type -AssemblyName Microsoft.VisualBasic; [Microsoft.VisualBasic.FileIO.FileSystem]::DeleteDirectory($env:AERA_TRASH_PATH, 'OnlyErrorDialogs', 'SendToRecycleBin')"
    } else {
        "Add-Type -AssemblyName Microsoft.VisualBasic; [Microsoft.VisualBasic.FileIO.FileSystem]::DeleteFile($env:AERA_TRASH_PATH, 'OnlyErrorDialogs', 'SendToRecycleBin')"
    };
    let mut cmd = Command::new("powershell.exe");
    aera_ui::hide_console_window(&mut cmd);
    let out = cmd
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("AERA_TRASH_PATH", &clean_path)
        .output()
        .map_err(|e| FileOpError::Io(e.to_string()))?;
    if out.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(FileOpError::Io(if stderr.is_empty() {
            "Failed to move item to Recycle Bin".to_string()
        } else {
            stderr
        }))
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn move_to_trash_platform(_path: &Path) -> Result<(), FileOpError> {
    Err(FileOpError::Io(
        "Move to Trash is not supported on this platform".to_string(),
    ))
}

/// Moves `path` into `trash_dir` with a unique filename so existing trashed items are never overwritten.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(crate) fn move_to_trash_directory(
    path: &Path,
    trash_dir: &Path,
) -> Result<PathBuf, FileOpError> {
    fs::create_dir_all(trash_dir).map_err(|e| FileOpError::Io(e.to_string()))?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| FileOpError::Io("Invalid path".to_string()))?;
    let is_dir = fs::symlink_metadata(path).is_ok_and(|m| m.is_dir());
    let dest = unique_copy_destination(trash_dir, &name, is_dir);
    move_entry_to_exact_dest(path, &dest)?;
    Ok(dest)
}

/// Moves `path` into a FreeDesktop.org XDG Trash directory (`files/` + `info/*.trashinfo`).
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
pub(crate) fn move_to_xdg_trash(path: &Path, trash_root: &Path) -> Result<PathBuf, FileOpError> {
    let files_dir = trash_root.join("files");
    let info_dir = trash_root.join("info");
    fs::create_dir_all(&files_dir).map_err(|e| FileOpError::Io(e.to_string()))?;
    fs::create_dir_all(&info_dir).map_err(|e| FileOpError::Io(e.to_string()))?;

    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| FileOpError::Io("Invalid path".to_string()))?;
    let is_dir = fs::symlink_metadata(path).is_ok_and(|m| m.is_dir());
    let dest = unique_copy_destination(&files_dir, &name, is_dir);
    let dest_name = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or(name);

    let abs_path = aera_ui::canonicalize_path(path).unwrap_or_else(|_| path.to_path_buf());
    let encoded_path = percent_encode_trash_path(&abs_path.to_string_lossy());
    let deletion_date = format_xdg_deletion_date(std::time::SystemTime::now());
    let info_path = info_dir.join(format!("{dest_name}.trashinfo"));
    let info_body = format!("[Trash Info]\nPath={encoded_path}\nDeletionDate={deletion_date}\n");
    fs::write(&info_path, info_body).map_err(|e| FileOpError::Io(e.to_string()))?;

    if let Err(err) = move_entry_to_exact_dest(path, &dest) {
        let _ = fs::remove_file(&info_path);
        return Err(err);
    }
    Ok(dest)
}

#[cfg_attr(
    not(any(target_os = "macos", target_os = "linux", test)),
    allow(dead_code)
)]
fn move_entry_to_exact_dest(source: &Path, dest: &Path) -> Result<(), FileOpError> {
    match fs::rename(source, dest) {
        Ok(()) => Ok(()),
        Err(err) => {
            if copy_path_recursive(source, dest).is_ok() {
                let remove_res = if source.is_dir() {
                    fs::remove_dir_all(source)
                } else {
                    fs::remove_file(source)
                };
                remove_res.map_err(|e| FileOpError::Io(e.to_string()))
            } else {
                let _ = if dest.is_dir() {
                    fs::remove_dir_all(dest)
                } else {
                    fs::remove_file(dest)
                };
                Err(FileOpError::Io(err.to_string()))
            }
        }
    }
}

#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn format_xdg_deletion_date(now: std::time::SystemTime) -> String {
    let secs = now
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let days = (secs / 86_400).cast_signed();
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;

    // Howard Hinnant's civil-from-days algorithm (UTC).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097).cast_unsigned();
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe.cast_signed() + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}")
}

#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn percent_encode_trash_path(raw: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(raw.len());
    for byte in raw.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                out.push(char::from(*byte));
            }
            other => {
                let _ = write!(out, "%{other:02X}");
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aera-file-ops-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn rename_selection_selects_stem_for_files_and_full_name_for_dirs_or_dotfiles() {
        assert_eq!(rename_selection_range("report.md", false), 0..6);
        assert_eq!(rename_selection_range("archive.tar.gz", false), 0..11);
        assert_eq!(rename_selection_range(".gitignore", false), 0..10);
        assert_eq!(rename_selection_range("README", false), 0..6);
        assert_eq!(rename_selection_range("v1.0.release", true), 0..12);
    }

    #[test]
    fn validate_names_reject_traversal_and_empty_inputs() {
        assert_eq!(validate_single_name("   "), Err(FileOpError::EmptyName));
        assert!(validate_single_name("..").is_err());
        assert!(validate_single_name(".").is_err());
        assert!(validate_single_name("a/b").is_err());
        assert!(validate_single_name("a\\b").is_err());
        assert_eq!(validate_single_name("  notes.md  "), Ok("notes.md"));

        assert!(validate_relative_subpath("/abs/path").is_err());
        assert!(validate_relative_subpath("docs/../secret").is_err());
        assert!(validate_relative_subpath("docs//notes.md").is_err());
        assert!(validate_relative_subpath("C:\\evil").is_err());
        assert_eq!(
            validate_relative_subpath("docs/2026/notes.md"),
            Ok(PathBuf::from("docs").join("2026").join("notes.md"))
        );
    }

    #[test]
    fn create_file_and_folder_support_nested_paths_and_prevent_overwrite() {
        let root = temp_dir("create");

        let file = create_file(&root, "notes/todo.md").expect("create nested file");
        assert!(file.is_file());
        assert_eq!(file, root.join("notes").join("todo.md"));

        // Creating the same file again must fail without truncating.
        fs::write(&file, "keep me").expect("write");
        assert!(matches!(
            create_file(&root, "notes/todo.md"),
            Err(FileOpError::AlreadyExists(_))
        ));
        assert_eq!(fs::read_to_string(&file).expect("read"), "keep me");

        let folder = create_folder(&root, "assets/images").expect("create nested folder");
        assert!(folder.is_dir());
        assert!(matches!(
            create_folder(&root, "assets/images"),
            Err(FileOpError::AlreadyExists(_))
        ));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rename_entry_handles_normal_case_only_and_collision() {
        let root = temp_dir("rename");
        let a = root.join("draft.md");
        let b = root.join("final.md");
        fs::write(&a, "draft").expect("write a");
        fs::write(&b, "final").expect("write b");

        // Collision with another file must fail.
        assert!(matches!(
            rename_entry(&a, "final.md"),
            Err(FileOpError::AlreadyExists(_))
        ));
        assert_eq!(fs::read_to_string(&b).expect("read b"), "final");

        // Case-only rename on macOS/Windows or Linux succeeds cleanly.
        let renamed_case = rename_entry(&a, "Draft.md").expect("case-only rename");
        assert_eq!(renamed_case.file_name(), Some(OsStr::new("Draft.md")));
        assert_eq!(fs::read_to_string(&renamed_case).expect("read"), "draft");

        // Standard rename.
        let renamed = rename_entry(&renamed_case, "notes.md").expect("rename");
        assert_eq!(renamed, root.join("notes.md"));
        assert!(renamed.is_file());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn move_entry_moves_files_and_blocks_self_or_ancestor_drop() {
        let root = temp_dir("move");
        let dir_a = root.join("a");
        let dir_a_sub = dir_a.join("sub");
        let dir_b = root.join("b");
        fs::create_dir_all(&dir_a_sub).expect("mkdir a/sub");
        fs::create_dir_all(&dir_b).expect("mkdir b");

        let file = dir_a.join("hello.txt");
        fs::write(&file, "hi").expect("write");

        // Cannot move into same parent or move folder into itself/descendant.
        assert!(!can_move_entry(&file, &dir_a));
        assert!(!can_move_entry(&dir_a, &dir_a));
        assert!(!can_move_entry(&dir_a, &dir_a_sub));
        assert!(can_move_entry(&file, &dir_b));
        assert!(can_move_entry(&dir_a, &dir_b));

        // Move file into b.
        let moved = move_entry(&file, &dir_b).expect("move file");
        assert_eq!(moved, dir_b.join("hello.txt"));
        assert!(!file.exists());
        assert_eq!(fs::read_to_string(&moved).expect("read"), "hi");

        // Collision in target refuses to overwrite.
        let dup = dir_a.join("hello.txt");
        fs::write(&dup, "other").expect("write dup");
        assert!(matches!(
            move_entry(&dup, &dir_b),
            Err(FileOpError::AlreadyExists(_))
        ));

        // Move entire directory a into b.
        let moved_dir = move_entry(&dir_a, &dir_b).expect("move dir");
        assert_eq!(moved_dir, dir_b.join("a"));
        assert!(moved_dir.join("sub").is_dir());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn copy_external_entries_copies_files_and_folders_with_unique_names() {
        let root = temp_dir("copy-ext");
        let ext = temp_dir("copy-ext-src");
        let src_file = ext.join("brief.md");
        fs::write(&src_file, "# Brief").expect("write src");

        let first =
            copy_external_entries(std::slice::from_ref(&src_file), &root).expect("first copy");
        assert_eq!(first, vec![root.join("brief.md")]);

        let second =
            copy_external_entries(std::slice::from_ref(&src_file), &root).expect("second copy");
        assert_eq!(second, vec![root.join("brief copy.md")]);

        let third = copy_external_entries(&[src_file], &root).expect("third copy");
        assert_eq!(third, vec![root.join("brief copy 2.md")]);

        // Copying a directory into itself is rejected.
        let sub = root.join("sub");
        fs::create_dir_all(&sub).expect("mkdir sub");
        assert!(matches!(
            copy_external_entries(std::slice::from_ref(&root), &sub),
            Err(FileOpError::InvalidMove(_))
        ));

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&ext);
    }

    #[test]
    fn trash_directory_and_xdg_trash_preserve_files_and_avoid_collisions() {
        let root = temp_dir("trash");
        let trash_dir = root.join("trash-bin");
        let xdg_trash = root.join("xdg-trash");

        let f1 = root.join("old.txt");
        fs::write(&f1, "v1").expect("write f1");
        let t1 = move_to_trash_directory(&f1, &trash_dir).expect("trash f1");
        assert!(!f1.exists());
        assert_eq!(fs::read_to_string(&t1).expect("read t1"), "v1");

        // Second file with same name gets a unique name in trash.
        fs::write(&f1, "v2").expect("write f1 v2");
        let t2 = move_to_trash_directory(&f1, &trash_dir).expect("trash f1 v2");
        assert_ne!(t1, t2);
        assert_eq!(fs::read_to_string(&t2).expect("read t2"), "v2");

        // XDG trash writes both files/ entry and info/*.trashinfo.
        let f2 = root.join("my report.md");
        fs::write(&f2, "report").expect("write f2");
        let xdg_dest = move_to_xdg_trash(&f2, &xdg_trash).expect("xdg trash");
        assert!(!f2.exists());
        assert_eq!(fs::read_to_string(&xdg_dest).expect("read xdg"), "report");
        let info = fs::read_to_string(xdg_trash.join("info/my report.md.trashinfo"))
            .expect("read trashinfo");
        assert!(info.contains("[Trash Info]"));
        assert!(info.contains("my%20report.md"));
        assert!(info.contains("DeletionDate="));
        assert_eq!(
            format_xdg_deletion_date(std::time::UNIX_EPOCH),
            "1970-01-01T00:00:00"
        );
        assert!(is_windows_reserved_name("CON"));
        assert!(is_windows_reserved_name("nul.txt"));
        assert!(!is_windows_reserved_name("console.rs"));

        let _ = fs::remove_dir_all(&root);
    }
}
