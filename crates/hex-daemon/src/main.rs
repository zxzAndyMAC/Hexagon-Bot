#![forbid(unsafe_code)]
use hex_daemon::{Error, Result, platform::Release, transport::serve_with_release};
use std::{io::Read, process::ExitCode};

fn run() -> Result<()> {
    let root = std::env::args_os().nth(1).ok_or(Error::Invalid)?;
    // The launching shell passes a fresh 256-bit application key via a
    // private pipe. Never accept credentials via argv, env or disk.
    let mut key = zeroize::Zeroizing::new([0; 32]);
    std::io::stdin().read_exact(key.as_mut())?;
    // An optional offline release is supplied by the trusted host, never a driver.
    let mut args = std::env::args_os().skip(2);
    let release = if let Some(staged) = args.next() {
        let version = args.next().ok_or(Error::Invalid)?;
        let digest = args.next().ok_or(Error::Invalid)?;
        let hex = digest
            .to_str()
            .filter(|s| s.len() == 64 && s.is_ascii())
            .ok_or(Error::Invalid)?;
        let mut sum = [0; 32];
        for (i, b) in sum.iter_mut().enumerate() {
            *b = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).map_err(|_| Error::Invalid)?;
        }
        let home = std::env::var_os("HOME").ok_or(Error::Invalid)?;
        Some(
            Release::codex(version.to_str().ok_or(Error::Invalid)?, sum)?
                .preview(std::path::Path::new(&staged), std::path::Path::new(&home))?,
        )
    } else {
        None
    };
    serve_with_release(std::path::Path::new(&root), *key, release)
}
fn main() -> ExitCode {
    if run().is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
