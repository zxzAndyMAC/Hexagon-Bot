// A private signed Mach-O used only in an isolated temporary home.
use std::io::{self, BufRead, IsTerminal, Write};
fn main() -> io::Result<()> {
    if std::env::args().nth(1).as_deref() == Some("separate") {
        std::thread::sleep(std::time::Duration::from_millis(400));
        return std::fs::write("separate-finished", b"done");
    }
    let mut out = io::stdout().lock();
    if io::stdin().is_terminal() {
        writeln!(out, "fixture-tty")?;
        out.flush()?;
    } else {
        let mut lines = io::stdin().lock().lines();
        if let Some(Ok(request)) = lines.next() {
            if request.contains("verify-pipe") || std::path::Path::new("verify-pipe").exists() {
                use std::io::Read;
                let mut synthetic = [0; 3];
                std::fs::File::open("/dev/fd/3")?.read_exact(&mut synthetic)?;
                if synthetic != [42, 13, 8] {
                    return Ok(());
                }
            }
            if request.contains("detach") {
                use std::os::unix::process::CommandExt;
                let child = std::process::Command::new(std::env::current_exe()?)
                    .arg("separate")
                    .process_group(0)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()?;
                std::thread::spawn(move || {
                    let mut child = child;
                    let _ = child.wait();
                });
            }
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
                let capable = !std::path::Path::new("no-extension").exists();
                writeln!(
                    out,
                    r#"{{"id":1,"result":{{"protocolVersion":1,"capabilities":{{"experimental":{{"hexagonRestore":{capable}}}}}}}}}"#
                )?;
                out.flush()?;
                for line in lines {
                    let line = line?;
                    if !capable || !line.contains("_hexagon/restore") {
                        break;
                    }
                    let field = |name: &str| {
                        line.split_once(name)
                            .and_then(|(_, s)| s.split([',', '}']).next())
                            .unwrap_or("null")
                    };
                    let attempt = field("\"attemptId\":");
                    let digest = field("\"payloadHash\":");
                    let through = field("\"through\":");
                    let applied = !line.contains("hidden-peer")
                        && !line.contains("force-reject")
                        && (!line.contains("answer-b")
                            || (line.contains("question-a")
                                && line.contains("completed_tool_receipts")));
                    if applied && line.contains("answer-b") {
                        std::fs::write("restored", b"ok")?;
                    }
                    let cursor = if line.contains("bad-watermark") {
                        "0"
                    } else {
                        through
                    };
                    writeln!(
                        out,
                        r#"{{"id":2,"result":{{"applied":{applied},"attemptId":{attempt},"through":{cursor},"payloadHash":{digest}}}}}"#
                    )?;
                    out.flush()?;
                }
            } else {
                writeln!(out, "{{\"id\":1,\"result\":true}}")?;
            }
            out.flush()?;
        }
    }
    std::thread::sleep(std::time::Duration::from_secs(20));
    Ok(())
}
