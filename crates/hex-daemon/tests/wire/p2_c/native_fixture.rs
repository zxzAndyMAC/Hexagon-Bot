use std::io::{self, BufRead, Read, Write};
fn main() -> io::Result<()> {
    let home = std::env::home_dir().ok_or(io::ErrorKind::NotFound)?;
    std::fs::write(
        home.join("observed-cwd"),
        std::env::current_dir()?.as_os_str().as_encoded_bytes(),
    )?;
    let mut input = io::stdin().lock();
    let mut out = io::stdout().lock();
    if std::env::args().nth(1).as_deref() == Some("acp") {
        for reply in [
            r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}"#,
            r#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s"}}"#,
            r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"ok"}}}}"#,
        ] {
            let mut line = String::new();
            input.read_line(&mut line)?;
            if line.contains("session/new") {
                std::fs::write(home.join("acp-cwd"), line)?;
            }
            writeln!(out, "{reply}")?;
            out.flush()?;
        }
        writeln!(
            out,
            "{}",
            r#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}"#
        )?;
    } else {
        let mut input_text = String::new();
        input.read_to_string(&mut input_text)?;
        let mut args = std::env::args_os();
        if args.any(|arg| arg == "--image") {
            let path = std::path::PathBuf::from(args.next().ok_or(io::ErrorKind::InvalidInput)?);
            if !std::fs::read(&path)?.starts_with(b"\x89PNG") {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let marker = home.join("native-image-path");
            std::fs::write(&marker, path.as_os_str().as_encoded_bytes())?;
            std::fs::rename(marker, home.join("image-ready"))?;
            if home.join("hold-image").is_file() {
                std::thread::sleep(std::time::Duration::from_secs(10));
            }
        }
        if let Ok(lines) = std::fs::read_to_string(home.join("native-events")) {
            writeln!(out, "{lines}")?;
        }
        writeln!(
            out,
            "{}",
            r#"{"type":"item.completed","item":{"id":"last","type":"agent_message","text":"ok"}}"#
        )?;
        writeln!(
            out,
            "{}",
            r#"{"type":"turn.completed","usage":{"input_tokens":5,"output_tokens":2}}"#
        )?;
    }
    Ok(())
}
