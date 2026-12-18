//! Wire protocol framing, RPC messages, stream payloads, profile rules, and command encoding.

pub mod command;
pub mod profile;
pub mod rpc;
pub mod stream;

use std::io::{Read as _, Write as _};

use anyhow::{Context as _, bail};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};

pub const PROTOCOL_VERSION: u16 = 2;
pub const APP_VERSION: &str = env!("AERA_APP_VERSION");
pub const DAEMON_VERSION: &str = env!("AERA_DAEMON_VERSION");
pub const FRAME_HEADER_LEN: usize = 14;
pub const MAX_FRAME_PAYLOAD: usize = 16 * 1024 * 1024; // 16 MiB
pub const COMPRESS_THRESHOLD: usize = 4096; // gzip only when > 4 KiB
pub const FILE_CHUNK_SIZE: usize = 64 * 1024; // 64 KiB chunks (prevents head-of-line blocking)

/// Exit code returned by `aera-remote proxy --reconnect` when the daemon is dead.
pub const EXIT_CODE_SERVER_NOT_RUNNING: i32 = 90;

/// Extracts the `SemVer` core/pre-release portion before `+build_metadata`.
#[must_use]
pub fn daemon_version_core(version: &str) -> &str {
    version.trim().split('+').next().unwrap_or("")
}

/// Returns `true` when `installed` matches `expected` on protocol/app version, ignoring `+git_sha`
/// build metadata so dev builds on newer commits stay compatible with the matching release tag.
#[must_use]
pub fn is_compatible_daemon_version(installed: &str, expected: &str) -> bool {
    let installed_core = daemon_version_core(installed);
    let expected_core = daemon_version_core(expected);
    !installed_core.is_empty() && installed_core == expected_core
}

fn parse_version_banner(banner: &str) -> Option<(&str, &str)> {
    let mut protocol = None;
    let mut version = None;
    for token in banner.split_whitespace() {
        if let Some(p) = token.strip_prefix("protocol=") {
            protocol = Some(p);
        } else if let Some(v) = token.strip_prefix("version=") {
            version = Some(v);
        }
    }
    match (protocol, version) {
        (Some(p), Some(v)) if !p.is_empty() && !v.is_empty() => Some((p, v)),
        _ => None,
    }
}

/// Compares two `aera-remote version` banners (`protocol=<P> version=<V>`), ignoring `+git_sha`
/// build metadata while still requiring identical `protocol` and `SemVer` core.
#[must_use]
pub fn is_compatible_version_banner(installed_banner: &str, expected_banner: &str) -> bool {
    let installed_trimmed = installed_banner.trim();
    let expected_trimmed = expected_banner.trim();
    if installed_trimmed.is_empty() || expected_trimmed.is_empty() {
        return false;
    }
    if let (Some((inst_proto, inst_ver)), Some((exp_proto, exp_ver))) = (
        parse_version_banner(installed_trimmed),
        parse_version_banner(expected_trimmed),
    ) {
        inst_proto == exp_proto && is_compatible_daemon_version(inst_ver, exp_ver)
    } else {
        installed_trimmed == expected_trimmed
    }
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameKind {
    Ping = 1,
    Pong = 2,
    Request = 3,
    Response = 4,
    Error = 5,
    /// Subscriptions: ACP events, `RepoWatchEvent`, `ProfileUpdated`.
    StreamEvent = 6,
    /// Chunked binary transfers (files, profiles, large diffs) without base64.
    StreamChunk = 7,
    StreamEnd = 8,
    /// Cancellation of a long-running RPC (e.g. `ProjectSearch`).
    CancelRequest = 9,
}

impl TryFrom<u8> for FrameKind {
    type Error = anyhow::Error;

    fn try_from(value: u8) -> anyhow::Result<Self> {
        match value {
            1 => Ok(Self::Ping),
            2 => Ok(Self::Pong),
            3 => Ok(Self::Request),
            4 => Ok(Self::Response),
            5 => Ok(Self::Error),
            6 => Ok(Self::StreamEvent),
            7 => Ok(Self::StreamChunk),
            8 => Ok(Self::StreamEnd),
            9 => Ok(Self::CancelRequest),
            other => bail!("unknown frame kind: {other}"),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FrameFlags(pub u8);

impl FrameFlags {
    pub const GZIP: u8 = 1 << 0;
    pub const RAW_BYTES: u8 = 1 << 1;

    #[inline]
    pub const fn contains(self, bit: u8) -> bool {
        (self.0 & bit) != 0
    }
}

/// Fixed 14-byte header: `[len: u32 LE][flags: u8][kind: u8][id: u64 LE]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHeader {
    pub len: u32,
    pub flags: FrameFlags,
    pub kind: FrameKind,
    /// `request_id` for Request/Response/Error/Cancel, `stream_id` for Stream*.
    pub id: u64,
}

impl FrameHeader {
    #[inline]
    pub fn encode(self, dst: &mut [u8; FRAME_HEADER_LEN]) {
        dst[0..4].copy_from_slice(&self.len.to_le_bytes());
        dst[4] = self.flags.0;
        dst[5] = self.kind as u8;
        dst[6..14].copy_from_slice(&self.id.to_le_bytes());
    }

    #[inline]
    pub fn decode(src: &[u8; FRAME_HEADER_LEN]) -> anyhow::Result<Self> {
        let len = u32::from_le_bytes([src[0], src[1], src[2], src[3]]);
        if (len as usize) > MAX_FRAME_PAYLOAD {
            bail!("frame payload length {len} exceeds maximum {MAX_FRAME_PAYLOAD}");
        }
        let flags = FrameFlags(src[4]);
        let kind = FrameKind::try_from(src[5])?;
        let id = u64::from_le_bytes([
            src[6], src[7], src[8], src[9], src[10], src[11], src[12], src[13],
        ]);
        Ok(Self {
            len,
            flags,
            kind,
            id,
        })
    }
}

/// Reusable frame codec with amortized O(1) buffer allocations per frame.
#[derive(Debug, Default)]
pub struct FrameCodec {
    read_buf: Vec<u8>,
    decompress_buf: Vec<u8>,
    write_buf: Vec<u8>,
}

impl FrameCodec {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads the next frame into `read_buf` (or `decompress_buf`), returning `Ok(None)` on clean EOF.
    pub async fn read_frame<'a, R: AsyncRead + Unpin>(
        &'a mut self,
        reader: &mut R,
    ) -> anyhow::Result<Option<(FrameHeader, &'a [u8])>> {
        let mut hdr_bytes = [0u8; FRAME_HEADER_LEN];
        let mut read_so_far = 0usize;
        while read_so_far < FRAME_HEADER_LEN {
            let n = reader
                .read(&mut hdr_bytes[read_so_far..])
                .await
                .context("failed reading frame header")?;
            if n == 0 {
                if read_so_far == 0 {
                    return Ok(None);
                }
                bail!(
                    "unexpected EOF while reading frame header ({read_so_far}/{FRAME_HEADER_LEN} bytes)"
                );
            }
            read_so_far += n;
        }

        let header = FrameHeader::decode(&hdr_bytes)?;
        let payload_len = header.len as usize;
        self.read_buf.resize(payload_len, 0);
        if payload_len > 0 {
            reader
                .read_exact(&mut self.read_buf[..payload_len])
                .await
                .context("failed reading frame payload")?;
        }

        if header.flags.contains(FrameFlags::GZIP) {
            self.decompress_buf.clear();
            let decoder = GzDecoder::new(&self.read_buf[..payload_len]);
            let mut limited = decoder.take((MAX_FRAME_PAYLOAD + 1) as u64);
            limited
                .read_to_end(&mut self.decompress_buf)
                .context("failed decompressing gzip frame payload")?;
            if self.decompress_buf.len() > MAX_FRAME_PAYLOAD {
                bail!("decompressed frame payload exceeds maximum {MAX_FRAME_PAYLOAD}");
            }
            Ok(Some((header, &self.decompress_buf)))
        } else {
            Ok(Some((header, &self.read_buf[..payload_len])))
        }
    }

    /// Encodes header + (optionally gzip-compressed) payload into `write_buf` and writes to `writer`.
    pub async fn write_frame<W: AsyncWrite + Unpin>(
        &mut self,
        writer: &mut W,
        kind: FrameKind,
        id: u64,
        raw_bytes: bool,
        payload: &[u8],
    ) -> anyhow::Result<()> {
        if payload.len() > MAX_FRAME_PAYLOAD {
            bail!(
                "outgoing frame payload {} exceeds maximum {MAX_FRAME_PAYLOAD}",
                payload.len()
            );
        }

        self.write_buf.clear();
        self.write_buf.resize(FRAME_HEADER_LEN, 0);

        let mut flags = if raw_bytes { FrameFlags::RAW_BYTES } else { 0 };

        if payload.len() > COMPRESS_THRESHOLD {
            let mut encoder = GzEncoder::new(&mut self.write_buf, Compression::fast());
            encoder
                .write_all(payload)
                .context("failed compressing frame payload")?;
            encoder
                .finish()
                .context("failed finishing gzip frame compression")?;
            let compressed_len = self.write_buf.len() - FRAME_HEADER_LEN;
            if compressed_len < payload.len() {
                flags |= FrameFlags::GZIP;
            } else {
                // Compression did not help; revert and send raw bytes.
                self.write_buf.truncate(FRAME_HEADER_LEN);
                self.write_buf.extend_from_slice(payload);
            }
        } else {
            self.write_buf.extend_from_slice(payload);
        }

        let encoded_payload_len = self.write_buf.len() - FRAME_HEADER_LEN;
        let len_u32 =
            u32::try_from(encoded_payload_len).context("encoded frame payload exceeds u32::MAX")?;
        let header = FrameHeader {
            len: len_u32,
            flags: FrameFlags(flags),
            kind,
            id,
        };
        let hdr_slice: &mut [u8; FRAME_HEADER_LEN] = (&mut self.write_buf[..FRAME_HEADER_LEN])
            .try_into()
            .context("header slice length mismatch")?;
        header.encode(hdr_slice);

        writer
            .write_all(&self.write_buf)
            .await
            .context("failed writing frame")?;
        writer.flush().await.context("failed flushing frame")?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn buffer_capacities(&self) -> (usize, usize, usize) {
        (
            self.read_buf.capacity(),
            self.decompress_buf.capacity(),
            self.write_buf.capacity(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_header_roundtrip() {
        let hdr = FrameHeader {
            len: 12345,
            flags: FrameFlags(FrameFlags::GZIP | FrameFlags::RAW_BYTES),
            kind: FrameKind::StreamEvent,
            id: 0x0102_0304_0506_0708,
        };
        let mut buf = [0u8; FRAME_HEADER_LEN];
        hdr.encode(&mut buf);
        let decoded = FrameHeader::decode(&buf).expect("valid header");
        assert_eq!(decoded, hdr);
    }

    #[test]
    fn frame_header_rejects_oversized_payload() {
        let mut buf = [0u8; FRAME_HEADER_LEN];
        let bad_len = (MAX_FRAME_PAYLOAD as u32) + 1;
        buf[0..4].copy_from_slice(&bad_len.to_le_bytes());
        buf[5] = FrameKind::Request as u8;
        let err = FrameHeader::decode(&buf).expect_err("must reject > MAX_FRAME_PAYLOAD");
        assert!(err.to_string().contains("exceeds maximum"));
    }

    #[tokio::test]
    async fn frame_codec_roundtrip_and_zero_reallocation() {
        let (mut client_w, mut server_r) = tokio::io::duplex(256 * 1024);
        let mut writer_codec = FrameCodec::new();
        let mut reader_codec = FrameCodec::new();

        // Warm up with a 16 KiB compressible payload and a 256 B raw payload.
        let large_payload = vec![b'A'; 16 * 1024];
        writer_codec
            .write_frame(
                &mut client_w,
                FrameKind::Response,
                42,
                false,
                &large_payload,
            )
            .await
            .expect("write large");
        let (hdr, data) = reader_codec
            .read_frame(&mut server_r)
            .await
            .expect("read large")
            .expect("frame present");
        assert_eq!(hdr.kind, FrameKind::Response);
        assert_eq!(hdr.id, 42);
        assert!(hdr.flags.contains(FrameFlags::GZIP));
        assert_eq!(data, large_payload.as_slice());

        let warmed_caps_w = writer_codec.buffer_capacities();
        let warmed_caps_r = reader_codec.buffer_capacities();

        // Subsequent smaller frames must NOT reallocate read_buf, decompress_buf, or write_buf.
        for i in 0..32u64 {
            let small = format!("payload-{i}");
            writer_codec
                .write_frame(
                    &mut client_w,
                    FrameKind::StreamEvent,
                    i,
                    true,
                    small.as_bytes(),
                )
                .await
                .expect("write small");
            let (h, body) = reader_codec
                .read_frame(&mut server_r)
                .await
                .expect("read small")
                .expect("frame present");
            assert_eq!(h.kind, FrameKind::StreamEvent);
            assert!(h.flags.contains(FrameFlags::RAW_BYTES));
            assert_eq!(body, small.as_bytes());
        }

        assert_eq!(writer_codec.buffer_capacities(), warmed_caps_w);
        assert_eq!(reader_codec.buffer_capacities(), warmed_caps_r);

        drop(client_w);
        let eof = reader_codec
            .read_frame(&mut server_r)
            .await
            .expect("clean eof");
        assert!(eof.is_none());
    }

    #[test]
    fn daemon_version_compatibility_ignores_build_sha_only() {
        assert!(is_compatible_daemon_version(
            "0.0.2+26ffa5ee7af8",
            "0.0.2+0ce2d9cc5232"
        ));
        assert!(is_compatible_version_banner(
            "protocol=1 version=0.0.2+26ffa5ee7af8",
            "protocol=1 version=0.0.2+0ce2d9cc5232"
        ));
        assert!(!is_compatible_version_banner(
            "protocol=2 version=0.0.2+26ffa5ee7af8",
            "protocol=1 version=0.0.2+0ce2d9cc5232"
        ));
        assert!(!is_compatible_version_banner(
            "protocol=1 version=0.0.1+26ffa5ee7af8",
            "protocol=1 version=0.0.2+0ce2d9cc5232"
        ));
        assert!(!is_compatible_daemon_version(
            "0.0.0-legacy",
            "0.0.2+0ce2d9cc5232"
        ));
        assert!(!is_compatible_daemon_version("", "0.0.2+0ce2d9cc5232"));
    }
}
