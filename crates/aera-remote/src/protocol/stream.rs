//! Binary stream event tags, framing helpers, and typed event payloads.

use std::collections::BTreeMap;

use anyhow::{Context as _, bail};
use bytes::{BufMut as _, Bytes, BytesMut};
use serde::{Deserialize, Serialize};

pub const STREAM_EVENT_PREFIX_LEN: usize = 9; // [seq: u64 LE][tag: u8]

/// Compact binary prefix inside `FrameKind::StreamEvent`:
/// `[seq: u64 LE][tag: u8][body...]`
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamEventTag {
    AcpRawNotification = 1,
    AcpLifecycle = 2,
    AcpFsWrite = 3,
    AcpPermissionReq = 4,
    AcpConfigUpdated = 5,
    RepoWatch = 6,
    SearchMatchBatch = 7,
    ProfileUpdated = 8,
    ReplayComplete = 9,
    PtyOutput = 12,
    PtyExited = 13,
    AcpElicitationReq = 14,
    AcpElicitationComplete = 15,
}

impl TryFrom<u8> for StreamEventTag {
    type Error = anyhow::Error;

    fn try_from(value: u8) -> anyhow::Result<Self> {
        match value {
            1 => Ok(Self::AcpRawNotification),
            2 => Ok(Self::AcpLifecycle),
            3 => Ok(Self::AcpFsWrite),
            4 => Ok(Self::AcpPermissionReq),
            5 => Ok(Self::AcpConfigUpdated),
            6 => Ok(Self::RepoWatch),
            7 => Ok(Self::SearchMatchBatch),
            8 => Ok(Self::ProfileUpdated),
            9 => Ok(Self::ReplayComplete),
            12 => Ok(Self::PtyOutput),
            13 => Ok(Self::PtyExited),
            14 => Ok(Self::AcpElicitationReq),
            15 => Ok(Self::AcpElicitationComplete),
            other => bail!("unknown StreamEventTag: {other}"),
        }
    }
}

/// Encodes `[seq: u64 LE][tag: u8][body...]` into a single contiguous `Bytes` allocation.
#[must_use]
pub fn encode_stream_event(seq: u64, tag: StreamEventTag, body: &[u8]) -> Bytes {
    let mut buf = BytesMut::with_capacity(STREAM_EVENT_PREFIX_LEN + body.len());
    buf.put_u64_le(seq);
    buf.put_u8(tag as u8);
    buf.put_slice(body);
    buf.freeze()
}

/// Encodes `[seq: u64 LE][tag: u8][body...]` into a caller-owned scratch buffer.
pub fn encode_stream_event_into(dst: &mut Vec<u8>, seq: u64, tag: StreamEventTag, body: &[u8]) {
    dst.clear();
    dst.reserve(STREAM_EVENT_PREFIX_LEN + body.len());
    dst.extend_from_slice(&seq.to_le_bytes());
    dst.push(tag as u8);
    dst.extend_from_slice(body);
}

/// Decodes `[seq: u64 LE][tag: u8][body...]` as zero-copy slice references.
pub fn decode_stream_event(frame_payload: &[u8]) -> anyhow::Result<(u64, StreamEventTag, &[u8])> {
    if frame_payload.len() < STREAM_EVENT_PREFIX_LEN {
        bail!(
            "stream event payload too short: {} < {STREAM_EVENT_PREFIX_LEN}",
            frame_payload.len()
        );
    }
    let seq_bytes: [u8; 8] = frame_payload[0..8]
        .try_into()
        .context("stream seq slice mismatch")?;
    let seq = u64::from_le_bytes(seq_bytes);
    let tag = StreamEventTag::try_from(frame_payload[8])?;
    Ok((seq, tag, &frame_payload[STREAM_EVENT_PREFIX_LEN..]))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RemoteAuthMethodKind {
    Agent,
    Terminal {
        args: Vec<String>,
        env: BTreeMap<String, String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteAuthMethod {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub kind: RemoteAuthMethodKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteConfigOptionValue {
    pub value: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteConfigOption {
    pub id: String,
    pub name: String,
    pub category: String,
    pub current_value: String,
    pub options: Vec<RemoteConfigOptionValue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum AcpLifecyclePayload {
    Connected {
        acp_session_id: String,
        agent_name: Option<String>,
        config_options: Vec<RemoteConfigOption>,
        #[serde(default)]
        supports_embedded_context: bool,
    },
    TurnFinished {
        stop_reason: String,
    },
    ConcurrentPromptRejected {
        message: String,
    },
    AuthRequired {
        agent_name: Option<String>,
        methods: Vec<RemoteAuthMethod>,
        error: Option<String>,
    },
    AuthUrl {
        url: String,
    },
    AuthFailed {
        error: String,
    },
    AuthSucceeded,
    Error {
        message: String,
    },
    Disconnected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpFsWritePayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub path: String,
    pub old_text: Option<String>,
    pub new_text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemotePermissionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemotePermissionOption {
    pub option_id: String,
    pub name: String,
    pub kind: RemotePermissionKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpPermissionReqPayload {
    pub permission_req_id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub title: String,
    pub tool_kind: Option<String>,
    pub detail: Option<String>,
    pub options: Vec<RemotePermissionOption>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpElicitationReqPayload {
    pub elicitation_req_id: u64,
    /// Raw JSON `CreateElicitationRequest` forwarded losslessly from the ACP agent.
    pub request_json: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpElicitationCompletePayload {
    pub elicitation_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayCompletePayload {
    pub after_seq: u64,
    pub head_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_session_id: Option<String>,
    #[serde(default)]
    pub agent_name: Option<String>,
    #[serde(default)]
    pub config_options: Vec<RemoteConfigOption>,
    #[serde(default)]
    pub is_streaming: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RemoteRepoWatchEvent {
    GitStateChanged,
    FilesChanged { paths: Vec<String> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteSearchLineRange {
    pub start_line: usize,
    pub end_line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteSearchFileHit {
    pub rel_path: String,
    pub text: String,
    pub ranges: Vec<RemoteSearchLineRange>,
    pub match_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RemoteSearchStreamEvent {
    Batch {
        files: Vec<RemoteSearchFileHit>,
        files_searched: usize,
    },
    Done {
        total_files_matched: usize,
        total_files_searched: usize,
        is_truncated: bool,
        regex_error: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtyExitedPayload {
    pub exit_code: Option<i32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_event_encode_decode_zero_copy() {
        let raw = br#"{"sessionId":"s1","update":{}}"#;
        let encoded = encode_stream_event(77, StreamEventTag::AcpRawNotification, raw);
        let (seq, tag, body) = decode_stream_event(&encoded).expect("decode");
        assert_eq!(seq, 77);
        assert_eq!(tag, StreamEventTag::AcpRawNotification);
        assert_eq!(body, raw);
    }
}
