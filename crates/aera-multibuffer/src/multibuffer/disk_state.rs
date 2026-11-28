use std::path::Path;

/// Lightweight metadata snapshot tracking mtime (nanosecond precision) and file size
/// for zero-read self-save detection without loading file contents into memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileDiskState {
    pub mtime_sec: i64,
    pub mtime_nsec: i64,
    pub size: u64,
}

impl FileDiskState {
    pub const fn new(mtime_sec: i64, mtime_nsec: i64, size: u64) -> Self {
        Self {
            mtime_sec,
            mtime_nsec,
            size,
        }
    }

    /// Queries the filesystem via `std::fs::metadata` (`stat()` syscall).
    pub fn query(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Some(Self {
                mtime_sec: meta.mtime(),
                mtime_nsec: meta.mtime_nsec(),
                size: meta.len(),
            })
        }
        #[cfg(not(unix))]
        {
            use std::time::UNIX_EPOCH;
            let modified = meta.modified().ok()?;
            let dur = modified.duration_since(UNIX_EPOCH).unwrap_or_default();
            Some(Self {
                mtime_sec: i64::try_from(dur.as_secs()).unwrap_or(i64::MAX),
                mtime_nsec: i64::from(dur.subsec_nanos()),
                size: meta.len(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::FileDiskState;

    #[test]
    fn query_detects_content_write_and_matches_unchanged_file() {
        let dir = std::env::temp_dir().join(format!(
            "aera-disk-state-test-{}-{}",
            std::process::id(),
            line!()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let file = dir.join("sample.txt");
        std::fs::write(&file, "hello").expect("write initial");

        let s1 = FileDiskState::query(&file).expect("stat 1");
        let s2 = FileDiskState::query(&file).expect("stat 2");
        assert_eq!(s1, s2);
        assert_eq!(s1.size, 5);

        std::fs::write(&file, "hello world!").expect("write updated");
        let s3 = FileDiskState::query(&file).expect("stat 3");
        assert_ne!(s1, s3);
        assert_eq!(s3.size, 12);

        assert!(FileDiskState::query(&dir.join("missing.txt")).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
