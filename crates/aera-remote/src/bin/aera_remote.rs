//! Entry point for the `aera-remote` headless server & proxy binary.

use aera_remote::server::{ServerCommand, run_cli};

#[tokio::main]
async fn main() {
    let cmd = match ServerCommand::parse_from_args(std::env::args()) {
        Ok(cmd) => cmd,
        Err(err) => {
            eprintln!("aera-remote error: {err}");
            std::process::exit(2);
        }
    };

    match run_cli(cmd).await {
        Ok(code) => {
            if code != 0 {
                std::process::exit(code);
            }
        }
        Err(err) => {
            eprintln!("aera-remote failed: {err:#}");
            std::process::exit(1);
        }
    }
}
