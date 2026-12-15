//! W15-W2A offline contracts. Only authenticated UDS peers, no subsystem runtimes.
mod browser;
mod budget;
mod chunks;
mod enrollment;
mod probe;
mod r6;
mod r7;
mod r8;
mod recheck;
mod review;
mod revision;
mod rpc;
mod settings;
mod stream;
mod w32;
mod wave3;

use super::*;
use hex_protocol::{
    CommandRequest as C, CommandResponse as A, QueryRequest as Q, QueryResponse as S,
};

fn desktop(m: &Mock) -> Desktop {
    let host = Arc::new(Host::new(PathBuf::new(), PathBuf::new()));
    host.ready.send_replace(Some(m.peer.clone()));
    Desktop::new(host, Shortcut::default())
}

fn frame(session: &str) -> BrowserFrameSummary {
    BrowserFrameSummary {
        frame_id: FrameId {
            session_id: session.into(),
            target_generation: 2.into(),
            document_epoch: 4.into(),
            sequence: 7.into(),
        },
        viewport: BrowserViewport::default(),
        viewport_box: ViewportBbox {
            x: 0.,
            y: 12.5,
            width: 800.,
            height: 600.,
        },
        origin: "https://offline.invalid".into(),
        png_byte_len: 84210.into(),
        captured_at_ms: SafeU64::MAX,
    }
}

fn input(data: String) -> C {
    C::WritePtyInput {
        pty_session_id: "p".into(),
        lane: PtyInputLane::Express,
        data,
    }
}

fn output(n: u32, data: String) -> StreamPayload {
    StreamPayload::PtyOutput {
        event: PtyStreamEvent::OutputChunk {
            pty_session_id: "p".into(),
            seq: n.into(),
            data,
            backpressure: Some(PtyBackpressureNotice {
                dropped_bytes: 4096.into(),
                truncated: true,
                coalesced_chunks: 6,
            }),
            timestamp_ms: SafeU64::MAX,
        },
    }
}

fn event(id: &str, n: u32, payload: StreamPayload) -> ServerFrame {
    ServerFrame::StreamEvent {
        subscription_id: id.into(),
        daemon_instance_epoch: 0.into(),
        seq: n.into(),
        payload,
    }
}

fn browser() -> StreamTopic {
    StreamTopic::BrowserStatus {
        session_id: "s".into(),
    }
}
fn pty() -> StreamTopic {
    StreamTopic::PtyOutput {
        pty_session_id: "p".into(),
    }
}

fn diagnostics(text: String) -> S {
    S::BrowserDiagnostics {
        diagnostics: BrowserDiagnosticsSnapshot {
            session_id: "s".into(),
            console: vec![BrowserConsoleEntry {
                trust: ContentTrust::UntrustedWebContent,
                level: "info".into(),
                text,
                source: BrowserConsoleSource::ConsoleApi,
                category: None,
                timestamp_ms: SafeU64::MAX,
            }],
            network: vec![],
            console_capacity: 128,
            network_capacity: 128,
        },
    }
}

fn diag_query() -> Q {
    Q::GetBrowserDiagnostics {
        session_id: "s".into(),
        limit: Some(64),
    }
}

fn record(name: &str, report: String) -> Test {
    if let Some(dir) = std::env::var_os("HEX_W2A_REPORT_DIR") {
        fs::write(PathBuf::from(dir).join(name), report)?;
    }
    Ok(())
}
