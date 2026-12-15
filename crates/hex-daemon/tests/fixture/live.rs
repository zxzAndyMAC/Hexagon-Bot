use std::io::{self, BufRead, Read, Write};
fn main() -> io::Result<()> {
    if let Some(h) = std::env::home_dir() {
        std::fs::write(h.join("native-start"), [])?;
        if h.join("with-selection").is_file(){
            std::fs::write(h.join("selected-args"), std::env::args().skip(1).collect::<Vec<_>>().join("\n"))?;
        }
    }
    let mut input = io::stdin().lock();
    let mut out = io::stdout().lock();
    if std::env::args().nth(1).as_deref() == Some("acp") {
        if let Some(home) = std::env::home_dir()
            && home.join("hold-acp").is_file()
        {
            input.read_line(&mut String::new())?;
            let mut started = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(home.join("acp-starts"))?;
            writeln!(started, "{}", std::process::id())?;
            // No initialize response until the daemon interrupts this process.
            std::thread::sleep(std::time::Duration::from_secs(10));
            return Ok(());
        }
        for reply in [
            r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}"#,
            r#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s"}}"#,
            r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"native hello"}}}}"#,
        ] {
            if input.read_line(&mut String::new())? == 0 {
                return Ok(());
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
        let mut prompt = String::new();
        input.read_to_string(&mut prompt)?;
        if prompt.contains("Unknown operation") {
            writeln!(
                out,
                "{}",
                r#"{"type":"item.started","item":{"id":"opaque","type":"file_change"}}"#
            )?;
            return Ok(());
        }
        writeln!(
            out,
            "{}",
            r#"{"type":"item.completed","item":{"id":"one","type":"agent_message","text":"native hello"}}"#
        )?;
        writeln!(
            out,
            "{}",
            r#"{"type":"turn.completed","usage":{"input_tokens":5,"output_tokens":2}}"#
        )?;
        if prompt.contains("Delay exit") {
            if let Some(home) = std::env::home_dir() {
                std::fs::write(home.join("draining"), std::process::id().to_string())?;
            }
            out.flush()?;
            std::thread::sleep(std::time::Duration::from_secs(10));
        }
    }
    Ok(())
}
