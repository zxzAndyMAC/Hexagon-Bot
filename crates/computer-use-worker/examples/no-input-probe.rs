//! Pass the candidate directory and its two trusted SHA-256 pins. EOF or
//! one byte on stdin closes the child. The external observer can inspect only
//! this worker while its pipe is held open.
#[cfg(unix)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use computer_use_worker::native::NativeHost;
    use std::io::{Read, Write};
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.len() != 3 {
        return Err("expected directory, host SHA-256, library SHA-256".into());
    }
    let mut host = NativeHost::launch(args[0].as_ref(), &std::env::temp_dir(), &args[1], &args[2])?;
    host.ping()?;
    println!(
        "{}",
        serde_json::json!({"pid":host.pid(),"probe":host.probe()})
    );
    std::io::stdout().flush()?;
    let mut byte = [0; 1];
    std::io::stdin().read(&mut byte).map(|_| ())?;
    host.close()?;
    println!("closed");
    Ok(())
}

#[cfg(not(unix))]
fn main() {
    eprintln!("unsupported_capability");
    std::process::exit(1);
}
