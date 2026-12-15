use std::{
    env, fs,
    io::{self, Read, Write},
    os::unix::fs::MetadataExt,
    path::PathBuf,
    process::{Command, Stdio},
};

fn main() -> io::Result<()> {
    let home = env::home_dir().ok_or(io::ErrorKind::NotFound)?;
    fs::write(home.join("started"), b"1")?;
    let args: Vec<String> = env::args().skip(1).collect();
    fs::write(home.join("args"), args.join("\n"))?;
    let mut pairs: Vec<String> = env::vars().map(|(k, v)| format!("{k}={v}")).collect();
    pairs.sort();
    fs::write(home.join("env"), pairs.join("\n"))?;
    let cwd = env::current_dir()?;
    fs::write(home.join("cwd"), cwd.as_os_str().as_encoded_bytes())?;
    let mode = fs::metadata(&cwd)?.mode() & 0o777;
    fs::write(home.join("cwd-mode"), format!("{mode:o}"))?;
    let mut prompt = String::new();
    io::stdin().lock().read_to_string(&mut prompt)?;
    fs::write(home.join("stdin"), &prompt)?;

    let is_claude = args.iter().any(|a| a == "--restricted");
    let is_gemini = args.iter().any(|a| a == "--policy");
    if is_gemini {
        let idx = args
            .iter()
            .position(|a| a == "--policy")
            .ok_or(io::ErrorKind::InvalidInput)?;
        let policy_path = PathBuf::from(args.get(idx + 1).ok_or(io::ErrorKind::InvalidInput)?);
        fs::write(
            home.join("policy-path"),
            policy_path.as_os_str().as_encoded_bytes(),
        )?;
        fs::write(home.join("policy"), fs::read(&policy_path)?)?;
    }

    let mut out = io::stdout().lock();
    if home.join("mode-cancel").is_file() {
        let mut child = Command::new("/bin/sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let marker = home.join("descendant-pid.tmp");
        fs::write(&marker, format!("{} {}", std::process::id(), child.id()))?;
        fs::rename(&marker, home.join("descendant-pid"))?;
        let first = if is_claude {
            r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"partial"}}}"#
        } else {
            r#"{"type":"message","role":"assistant","content":"partial","delta":true}"#
        };
        writeln!(out, "{first}")?;
        out.flush()?;
        let _ = child.wait();
        return Ok(());
    }

    if let Ok(lines) = fs::read_to_string(home.join("tool-events")) {
        for line in lines.lines().filter(|l| !l.trim().is_empty()) {
            writeln!(out, "{line}")?;
        }
        out.flush()?;
    }

    if is_claude {
        if home.join("mode-secret-thinking").is_file() {
            writeln!(
                out,
                "{}",
                r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m1"}}}"#
            )?;
            writeln!(
                out,
                "{}",
                r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"leak sk-ant-api03-1234567890abcdef1234567890abcdef"}}}"#
            )?;
        } else if home.join("mode-thinking").is_file() {
            writeln!(
                out,
                "{}",
                r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m1"}}}"#
            )?;
            writeln!(
                out,
                "{}",
                r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"private-claude-thought"}}}"#
            )?;
        }
        writeln!(
            out,
            "{}",
            r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"claude "}}}"#
        )?;
        writeln!(
            out,
            "{}",
            r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"ok"}}}"#
        )?;
        writeln!(
            out,
            "{}",
            r#"{"type":"result","subtype":"success","is_error":false,"result":"claude ok","usage":{"input_tokens":9,"output_tokens":4}}"#
        )?;
    } else if is_gemini {
        writeln!(
            out,
            "{}",
            r#"{"type":"message","role":"assistant","content":"gemini ","delta":true}"#
        )?;
        writeln!(
            out,
            "{}",
            r#"{"type":"message","role":"assistant","content":"ok","delta":true}"#
        )?;
        writeln!(
            out,
            "{}",
            r#"{"type":"result","status":"success","stats":{"input_tokens":8,"output_tokens":3}}"#
        )?;
    } else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "unknown wire"));
    }
    out.flush()
}
