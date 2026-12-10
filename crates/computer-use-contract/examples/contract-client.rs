//! Smoke client. Pass the path to the standalone Computer Use server.
use computer_use_contract::client::Client;
use serde_json::json;
use std::io::{self, BufReader};
use std::process::{Command, Stdio};

fn main() -> io::Result<()> {
    let path = std::env::args_os()
        .nth(1)
        .ok_or_else(|| io::Error::other("Expected server path"))?;
    let mut child = Command::new(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let pipes = (
        BufReader::new(child.stdout.take().unwrap()),
        child.stdin.take().unwrap(),
    );
    let run: io::Result<()> = (|| {
        let mut client = Client::connect(pipes.0, pipes.1)?;
        println!("{}", client.request("tools/list", json!({}))?);
        println!("{}",client.request("tools/call",json!({"name":"computer","arguments":{
            "protocol_version":1,"session_id":"contract-smoke","action":{"type":"screenshot"}
        }}))?);
        Ok(())
    })();
    if run.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    run?;
    if !status.success() {
        return Err(io::Error::other("Server failed"));
    }
    Ok(())
}
