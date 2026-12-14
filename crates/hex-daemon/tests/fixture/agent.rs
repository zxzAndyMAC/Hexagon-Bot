// A private signed Mach-O used only in an isolated temporary home.
use std::io::{self, BufRead, IsTerminal, Write};
fn main() -> io::Result<()> {
    if std::env::args().nth(1).as_deref() == Some("--fixture-ready") {
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("separate") {
        std::thread::sleep(std::time::Duration::from_millis(400));
        // The parent treats existence as completion. Publish only after the
        // full marker is written so an observer cannot see the empty inode.
        std::fs::write("separate-pending", b"done")?;
        return std::fs::rename("separate-pending", "separate-finished");
    }
    if std::path::Path::new("starts").exists() {
        std::fs::OpenOptions::new()
            .append(true)
            .open("starts")?
            .write_all(b"x")?;
    }
    let mut out = io::stdout().lock();
    if io::stdin().is_terminal() {
        if std::env::var_os("HOME")
            .is_some_and(|home| std::path::PathBuf::from(home).join("split-pty").exists())
        {
            let until = std::time::Instant::now() + std::time::Duration::from_secs(8);
            while std::env::var_os("HOME")
                .is_some_and(|home| std::path::PathBuf::from(home).join("split-pty").exists())
            {
                if std::time::Instant::now() > until {
                    return Ok(());
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            write!(out, "fixt")?;
            out.flush()?;
            std::thread::sleep(std::time::Duration::from_millis(150));
            writeln!(out, "ure-tty")?;
        } else {
            writeln!(out, "fixture-tty")?;
        }
        out.flush()?;
    } else {
        let mut lines = io::stdin().lock().lines();
        if let Some(Ok(request)) = lines.next() {
            let limit = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while std::path::Path::new("hold-initialize").exists() {
                if std::time::Instant::now() >= limit {
                    return Err(io::Error::other("test barrier"));
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            if let Ok(ms) = std::fs::read_to_string("initialize-delay") {
                std::thread::sleep(std::time::Duration::from_millis(
                    ms.parse::<u64>().map_err(io::Error::other)?.min(5000),
                ));
            }
            if std::path::Path::new("exit-early").exists() {
                return Ok(());
            }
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
                                && line.contains("\"allowEffects\":false")
                                && std::fs::read_to_string("expected")?
                                    .lines()
                                    .all(|x| line.contains(x))));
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
