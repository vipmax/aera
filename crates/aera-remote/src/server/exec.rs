//! `aera-remote exec`: reads length-prefixed `RemoteCommand` from stdin and calls `exec()`.

use std::os::unix::process::CommandExt as _;
use std::process::Command;

use anyhow::Context as _;

use crate::protocol::command::RemoteCommand;

pub fn execute_command() -> anyhow::Result<()> {
    let mut stdin = std::io::stdin().lock();
    let cmd = RemoteCommand::decode_from_reader(&mut stdin)
        .context("failed decoding RemoteCommand from stdin")?;
    drop(stdin);

    let mut command = Command::new(&cmd.program);
    command.args(&cmd.args);
    command.envs(&cmd.env);
    if let Some(dir) = &cmd.working_dir
        && !dir.is_empty()
    {
        command.current_dir(dir);
    }

    let err = command.exec();
    Err(anyhow::Error::new(err).context(format!("failed to exec '{}'", cmd.program)))
}
