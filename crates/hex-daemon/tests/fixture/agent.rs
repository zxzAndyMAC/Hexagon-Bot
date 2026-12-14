// A private signed Mach-O used only in an isolated temporary home.
use std::io::{self, BufRead, IsTerminal, Write};
fn main() -> io::Result<()> {
    let mut out = io::stdout().lock();
    if io::stdin().is_terminal() {
        writeln!(out, "fixture-tty")?;
        out.flush()?;
    } else {
        let mut lines = io::stdin().lock().lines();
        if let Some(Ok(request)) = lines.next() {
            if request.contains("hold") {
                use std::os::unix::process::CommandExt;
                return Err(std::process::Command::new("/bin/sh")
                    .args([
                        "-c",
                        r#"trap '' TERM; echo '{"id":1,"result":true}'; exec /bin/sleep 20"#,
                    ])
                    .exec());
            }
            writeln!(out, "{{\"id\":0}}")?;
            if request.contains("protocolVersion") {
                writeln!(out, "{{\"id\":1,\"result\":{{\"protocolVersion\":1}}}}")?;
            } else {
                writeln!(out, "{{\"id\":1,\"result\":true}}")?;
            }
            out.flush()?;
        }
    }
    std::thread::sleep(std::time::Duration::from_secs(20));
    Ok(())
}
