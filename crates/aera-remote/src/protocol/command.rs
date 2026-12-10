//! Length-prefixed `RemoteCommand` encoding for `aera-remote exec`.
//!
//! Passes program, args, env, and `working_dir` over stdin so secrets never appear in
//! shell command lines or `ps aux`.

use std::collections::BTreeMap;
use std::io::Read;

use anyhow::{Context as _, bail};
use serde::{Deserialize, Serialize};

const MAX_REMOTE_COMMAND_BYTES: usize = 1024 * 1024; // 1 MiB

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteCommand {
    pub program: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub working_dir: Option<String>,
}

impl RemoteCommand {
    /// Encodes `[u32 LE len][JSON]` for writing to stdin of `aera-remote exec`.
    pub fn encode(&self) -> anyhow::Result<Vec<u8>> {
        let json = serde_json::to_vec(self).context("failed to serialize RemoteCommand")?;
        if json.len() > MAX_REMOTE_COMMAND_BYTES {
            bail!(
                "RemoteCommand payload {} exceeds limit {MAX_REMOTE_COMMAND_BYTES}",
                json.len()
            );
        }
        let len_u32 = u32::try_from(json.len()).context("RemoteCommand length overflow")?;
        let mut out = Vec::with_capacity(4 + json.len());
        out.extend_from_slice(&len_u32.to_le_bytes());
        out.extend_from_slice(&json);
        Ok(out)
    }

    pub fn decode_from_reader(reader: &mut impl Read) -> anyhow::Result<Self> {
        let mut len_buf = [0u8; 4];
        reader
            .read_exact(&mut len_buf)
            .context("failed reading RemoteCommand length prefix")?;
        let len = u32::from_le_bytes(len_buf) as usize;
        if len > MAX_REMOTE_COMMAND_BYTES {
            bail!("RemoteCommand length {len} exceeds limit {MAX_REMOTE_COMMAND_BYTES}");
        }
        let mut payload = vec![0u8; len];
        reader
            .read_exact(&mut payload)
            .context("failed reading RemoteCommand payload")?;
        serde_json::from_slice(&payload).context("failed deserializing RemoteCommand")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_command_roundtrip() {
        let mut env = BTreeMap::new();
        env.insert(
            "API_KEY".to_string(),
            "secret value with spaces".to_string(),
        );
        let cmd = RemoteCommand {
            program: "/bin/sh".to_string(),
            args: vec!["-c".to_string(), "echo 'hello world'".to_string()],
            env,
            working_dir: Some("/srv/app/my project".to_string()),
        };
        let encoded = cmd.encode().expect("encode");
        let mut cursor = std::io::Cursor::new(encoded);
        let decoded = RemoteCommand::decode_from_reader(&mut cursor).expect("decode");
        assert_eq!(decoded, cmd);
    }
}
