//! `gp-layout` — thin wrapper around [gp_layout::run_cli].
//!
//! Every flag, every line of output and every exit code lives in the library
//! (`src/cli.rs`), so the same CLI can be driven from a test or from `gp-cli`
//! without a process boundary — and the repository gate keeps comparing exactly
//! the same bytes.

use std::process::ExitCode;

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    match gp_layout::run_cli(&argv) {
        Ok(code) => ExitCode::from(code as u8),
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}
