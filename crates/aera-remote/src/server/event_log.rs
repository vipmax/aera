//! Persistent append-only WAL + bounded RAM ring buffer for `O(Δ)` event replay.

use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{BufReader, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, bail};
use bytes::Bytes;

use crate::protocol::MAX_FRAME_PAYLOAD;
use crate::protocol::stream::StreamEventTag;

pub const RING_CAPACITY: usize = 2048;
pub const INDEX_STRIDE: u64 = 64;
const WAL_RECORD_HEADER_LEN: usize = 13; // [seq: u64 LE][tag: u8][len: u32 LE]

#[derive(Debug, Clone)]
pub struct LoggedEvent {
    pub seq: u64,
    pub tag: StreamEventTag,
    /// Pre-serialized payload bytes (`SessionNotification` JSON for `AcpRawNotification`).
    pub payload: Bytes,
}

#[derive(Debug)]
pub struct SessionEventLog {
    next_seq: u64,
    ring: VecDeque<LoggedEvent>,
    wal_path: PathBuf,
    wal_file: File,
    file_offset: u64,
    /// Sparse `(seq, file_offset)` index every `INDEX_STRIDE` records -> `O(log N)` seek.
    sparse_index: Vec<(u64, u64)>,
    write_scratch: Vec<u8>,
}

impl SessionEventLog {
    pub fn create(wal_path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let wal_path = wal_path.as_ref().to_path_buf();
        if let Some(parent) = wal_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create WAL dir {}", parent.display()))?;
        }
        let wal_file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&wal_path)
            .with_context(|| format!("failed to create WAL {}", wal_path.display()))?;

        Ok(Self {
            next_seq: 1,
            ring: VecDeque::with_capacity(RING_CAPACITY.min(64)),
            wal_path,
            wal_file,
            file_offset: 0,
            sparse_index: Vec::new(),
            write_scratch: Vec::with_capacity(4096),
        })
    }

    pub fn open_or_create(wal_path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let wal_path = wal_path.as_ref().to_path_buf();
        if !wal_path.exists() {
            return Self::create(&wal_path);
        }

        let mut reader = BufReader::new(
            File::open(&wal_path)
                .with_context(|| format!("failed to open existing WAL {}", wal_path.display()))?,
        );
        let mut ring = VecDeque::with_capacity(RING_CAPACITY.min(64));
        let mut sparse_index = Vec::new();
        let mut offset: u64 = 0;
        let mut last_seq: u64 = 0;

        loop {
            let Some((event, rec_len)) = read_wal_record(&mut reader)? else {
                break;
            };
            if (event.seq.saturating_sub(1)) % INDEX_STRIDE == 0 {
                sparse_index.push((event.seq, offset));
            }
            last_seq = event.seq;
            offset = offset.saturating_add(rec_len);
            if ring.len() >= RING_CAPACITY {
                ring.pop_front();
            }
            ring.push_back(event);
        }

        let mut wal_file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&wal_path)
            .with_context(|| format!("failed to reopen WAL for write {}", wal_path.display()))?;
        wal_file.seek(SeekFrom::Start(offset))?;
        wal_file.set_len(offset)?;

        Ok(Self {
            next_seq: last_seq.saturating_add(1),
            ring,
            wal_path,
            wal_file,
            file_offset: offset,
            sparse_index,
            write_scratch: Vec::with_capacity(4096),
        })
    }

    #[must_use]
    pub const fn head_seq(&self) -> u64 {
        self.next_seq.saturating_sub(1)
    }

    /// Assigns `seq`, appends `[seq:u64][tag:u8][len:u32][payload]` to WAL, and pushes to `ring`.
    pub fn append(
        &mut self,
        tag: StreamEventTag,
        payload: impl Into<Bytes>,
    ) -> anyhow::Result<LoggedEvent> {
        let payload: Bytes = payload.into();
        if payload.len() > MAX_FRAME_PAYLOAD {
            bail!(
                "WAL event payload {} exceeds MAX_FRAME_PAYLOAD {MAX_FRAME_PAYLOAD}",
                payload.len()
            );
        }
        let seq = self.next_seq;
        let len_u32 = u32::try_from(payload.len()).context("WAL payload len overflow")?;

        if (seq - 1).is_multiple_of(INDEX_STRIDE) {
            self.sparse_index.push((seq, self.file_offset));
        }

        self.write_scratch.clear();
        self.write_scratch
            .reserve(WAL_RECORD_HEADER_LEN + payload.len());
        self.write_scratch.extend_from_slice(&seq.to_le_bytes());
        self.write_scratch.push(tag as u8);
        self.write_scratch.extend_from_slice(&len_u32.to_le_bytes());
        self.write_scratch.extend_from_slice(&payload);

        self.wal_file
            .write_all(&self.write_scratch)
            .context("failed writing record to WAL")?;

        self.file_offset = self
            .file_offset
            .saturating_add(self.write_scratch.len() as u64);
        self.next_seq = self.next_seq.saturating_add(1);

        let event = LoggedEvent { seq, tag, payload };
        if self.ring.len() >= RING_CAPACITY {
            self.ring.pop_front();
        }
        self.ring.push_back(event.clone());
        Ok(event)
    }

    /// Returns all events with `seq > after_seq`.
    /// - Hits RAM ring with zero disk I/O when `after_seq + 1 >= ring.front().seq`.
    /// - Otherwise binary-searches `sparse_index` and scans the WAL tail.
    pub fn read_after(&self, after_seq: u64) -> anyhow::Result<Vec<LoggedEvent>> {
        let head = self.head_seq();
        if after_seq >= head {
            return Ok(Vec::new());
        }

        if let Some(front) = self.ring.front()
            && after_seq.saturating_add(1) >= front.seq
        {
            let start = self.ring.partition_point(|e| e.seq <= after_seq);
            let mut out = Vec::with_capacity(self.ring.len().saturating_sub(start));
            for ev in self.ring.range(start..) {
                out.push(ev.clone());
            }
            return Ok(out);
        }

        let idx = self.sparse_index.partition_point(|(s, _)| *s <= after_seq);
        let seek_offset = if idx == 0 {
            0
        } else {
            self.sparse_index[idx - 1].1
        };

        let mut file = File::open(&self.wal_path).with_context(|| {
            format!("failed opening WAL for replay {}", self.wal_path.display())
        })?;
        file.seek(SeekFrom::Start(seek_offset))?;
        let mut reader = BufReader::new(file);

        let estimated = usize::try_from(head.saturating_sub(after_seq)).unwrap_or(1024);
        let mut out = Vec::with_capacity(estimated.min(8192));

        loop {
            let Some((ev, _)) = read_wal_record(&mut reader)? else {
                break;
            };
            if ev.seq > after_seq {
                out.push(ev);
            }
        }
        Ok(out)
    }
}

fn read_wal_record<R: std::io::Read>(reader: &mut R) -> anyhow::Result<Option<(LoggedEvent, u64)>> {
    let mut hdr = [0u8; WAL_RECORD_HEADER_LEN];
    let mut read_len = 0usize;
    while read_len < WAL_RECORD_HEADER_LEN {
        let n = reader.read(&mut hdr[read_len..])?;
        if n == 0 {
            if read_len == 0 {
                return Ok(None);
            }
            // Trailing partial record (e.g. crash mid-write) -> stop cleanly.
            return Ok(None);
        }
        read_len += n;
    }

    let seq = u64::from_le_bytes(hdr[0..8].try_into().context("seq slice")?);
    let tag = StreamEventTag::try_from(hdr[8])?;
    let payload_len = u32::from_le_bytes(hdr[9..13].try_into().context("len slice")?) as usize;
    if payload_len > MAX_FRAME_PAYLOAD {
        bail!("corrupt WAL record payload length: {payload_len}");
    }

    let mut payload = vec![0u8; payload_len];
    if payload_len > 0 && reader.read_exact(&mut payload).is_err() {
        return Ok(None);
    }

    let total_len = (WAL_RECORD_HEADER_LEN + payload_len) as u64;
    Ok(Some((
        LoggedEvent {
            seq,
            tag,
            payload: Bytes::from(payload),
        },
        total_len,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_and_sparse_wal_replay_exact_delta() {
        let dir = tempfile::tempdir().expect("tempdir");
        let wal = dir.path().join("sess.wal");
        let mut log = SessionEventLog::create(&wal).expect("create log");

        let total = (RING_CAPACITY as u64) + 500; // exceed ring capacity to exercise WAL fallback
        for i in 1..=total {
            let body = format!("ev-{i}");
            let ev = log
                .append(StreamEventTag::AcpRawNotification, body.into_bytes())
                .expect("append");
            assert_eq!(ev.seq, i);
        }

        assert_eq!(log.head_seq(), total);

        // Hot RAM ring path (last 100 events)
        let ring_replay = log.read_after(total - 100).expect("ring replay");
        assert_eq!(ring_replay.len(), 100);
        assert_eq!(ring_replay[0].seq, total - 99);
        assert_eq!(ring_replay[99].seq, total);

        // Cold WAL sparse index path (from seq 137 -> skips sparse index to 129)
        let wal_replay = log.read_after(137).expect("wal replay");
        assert_eq!(wal_replay.len(), (total - 137) as usize);
        assert_eq!(wal_replay[0].seq, 138);
        assert_eq!(wal_replay.last().expect("last").seq, total);
        assert_eq!(wal_replay[0].payload.as_ref(), b"ev-138");

        // Full replay from 0
        let full = log.read_after(0).expect("full replay");
        assert_eq!(full.len(), total as usize);
        assert_eq!(full[0].seq, 1);

        // Reopen WAL from disk
        let reopened = SessionEventLog::open_or_create(&wal).expect("reopen");
        assert_eq!(reopened.head_seq(), total);
        let tail = reopened.read_after(total - 10).expect("tail after reopen");
        assert_eq!(tail.len(), 10);
        assert_eq!(tail[0].seq, total - 9);
    }
}
