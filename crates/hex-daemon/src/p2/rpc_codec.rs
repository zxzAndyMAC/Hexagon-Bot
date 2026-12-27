use crate::{
    Error, Result,
    platform::{RunRef, ready},
};
use nix::poll::PollFlags;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    process::{ChildStdin, ChildStdout, Command},
    time::{Duration, Instant},
};

const MAX_FRAME: usize = 4 * 1024 * 1024;

pub(super) enum Reply {
    Result(Value),
    ContentModified,
    ServerCancelled,
}

struct Timed(ChildStdout, Instant);
impl Read for Timed {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        ready(&self.0, PollFlags::POLLIN, self.1).map_err(std::io::Error::other)?;
        self.0.read(buf)
    }
}

pub(super) struct Rpc {
    run: RunRef,
    pgid: Option<i32>,
    input: ChildStdin,
    output: BufReader<Timed>,
    id: u64,
}

pub fn read_frame(reader: &mut impl BufRead) -> Result<Value> {
    let mut remaining = 8192;
    let mut size = None;
    loop {
        let mut line = String::new();
        let n = reader.by_ref().take(remaining).read_line(&mut line)?;
        remaining -= n as u64;
        if !line.ends_with("\r\n") {
            return Err(Error::Invalid);
        }
        if line == "\r\n" {
            break;
        }
        let (name, field) = line.split_once(':').ok_or(Error::Invalid)?;
        if name.eq_ignore_ascii_case("Content-Length") {
            let field = field.trim();
            if size.is_some() || !field.bytes().all(|b| b.is_ascii_digit()) {
                return Err(Error::Invalid);
            }
            size = field
                .parse::<usize>()
                .ok()
                .filter(|&n| (1..=MAX_FRAME).contains(&n));
            if size.is_none() {
                return Err(Error::Invalid);
            }
        }
    }
    let mut body = vec![0; size.ok_or(Error::Invalid)?];
    reader.read_exact(&mut body)?;
    let value: Value = serde_json::from_slice(&body).map_err(|_| Error::Invalid)?;
    if value["jsonrpc"] != "2.0" {
        return Err(Error::Invalid);
    }
    Ok(value)
}

impl Rpc {
    pub fn launch(command: &mut Command) -> Result<Self> {
        let mut run = RunRef::launch(command, false)?;
        let (input, out) = run.take_stdio()?;
        Ok(Self {
            pgid: Some(run.owned_group()),
            run,
            input,
            output: BufReader::new(Timed(out, Instant::now())),
            id: 0,
        })
    }
    pub fn group(&self) -> Option<i32> {
        self.pgid
    }

    fn write(&mut self, value: Value, end: Instant) -> Result<()> {
        let raw = serde_json::to_vec(&value).map_err(|_| Error::Invalid)?;
        if raw.len() > MAX_FRAME {
            return Err(Error::Invalid);
        }
        let header = format!("Content-Length: {}\r\n\r\n", raw.len());
        for chunk in std::iter::once(header.as_bytes()).chain(raw.chunks(512)) {
            ready(&self.input, PollFlags::POLLOUT, end)?;
            self.input.write_all(chunk)?;
        }
        Ok(())
    }

    pub fn notify(&mut self, method: &str, params: Value, end: Instant) -> Result<()> {
        self.write(
            json!({"jsonrpc":"2.0","method":method,"params":params}),
            end,
        )
    }

    pub fn request(&mut self, method: &str, params: &Value, end: Instant) -> Result<Reply> {
        self.id = self.id.checked_add(1).ok_or(Error::Exhausted)?;
        self.write(
            json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params}),
            end,
        )?;
        self.output.get_mut().1 = end;
        loop {
            if Instant::now() >= end {
                return Err(Error::Timeout);
            }
            let msg = read_frame(&mut self.output)?;
            if msg.get("method").is_some() {
                if let Some(id) = msg.get("id") {
                    self.write(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"unsupported"}}),end)?;
                }
            } else if msg["id"] == self.id {
                return match (msg.get("result"), msg.get("error")) {
                    (Some(value), None) => Ok(Reply::Result(value.clone())),
                    (None, Some(error)) => match error["code"].as_i64() {
                        Some(-32801) => Ok(Reply::ContentModified),
                        Some(-32802) => Ok(Reply::ServerCancelled),
                        _ => Err(Error::Invalid),
                    },
                    _ => Err(Error::Invalid),
                };
            }
        }
    }

    pub fn shutdown(&mut self) -> Result<()> {
        let end = Instant::now() + Duration::from_secs(2);
        if matches!(
            self.request("shutdown", &Value::Null, end),
            Ok(Reply::Result(_))
        ) {
            let _ = self.notify("exit", Value::Null, end);
            let mut buf = [0; 4096];
            while Instant::now() < end && matches!(self.output.read(&mut buf), Ok(1..)) {}
        }
        self.clear_before_wait();
        if self.run.stop().group_cleanup != crate::platform::Cleanup::Confirmed {
            return Err(Error::OutcomeUnknown);
        }
        Ok(())
    }

    // The mux owns the only observable PGID slot under its lock, including on init failure.
    fn clear_before_wait(&mut self) {
        self.pgid = None;
    }
}
impl Drop for Rpc {
    fn drop(&mut self) {
        self.clear_before_wait();
    }
}
