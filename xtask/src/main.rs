//! Developer tasks, run as `cargo xtask <cmd>`.

use std::process::ExitCode;

const USAGE: &str = "usage: cargo xtask <fetch-engine|verify-engine|gen-fixtures>";

fn main() -> ExitCode {
    let cmd = std::env::args().nth(1);
    match cmd.as_deref() {
        Some(c @ ("fetch-engine" | "verify-engine" | "gen-fixtures")) => {
            eprintln!("xtask {c}: not implemented yet");
            ExitCode::from(2)
        }
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(1)
        }
    }
}
