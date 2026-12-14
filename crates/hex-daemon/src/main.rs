#![forbid(unsafe_code)]

use std::process::ExitCode;

fn main() -> ExitCode {
    let _version = hex_daemon::transport::protocol_version();
    ExitCode::SUCCESS
}
