use hex_core::scm_worktree::{AccountScope, CheckRunStatus, RequestPriority::*};
use hex_daemon::scm::*;
use serde_json::json;
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::Arc,
    task::{Context, Poll, Wake, Waker},
};
type Test = Result<(), Box<dyn std::error::Error>>;
struct Thread(std::thread::Thread);
impl Wake for Thread {
    fn wake(self: Arc<Self>) {
        self.0.unpark()
    }
}
fn run<T>(task: impl Future<Output = T>) -> T {
    let w = Waker::from(Arc::new(Thread(std::thread::current())));
    let mut task = std::pin::pin!(task);
    loop {
        if let Poll::Ready(v) = task.as_mut().poll(&mut Context::from_waker(&w)) {
            return v;
        }
        std::thread::park()
    }
}
struct Local(TcpListener);
impl Http for Local {
    async fn send(&self, r: HttpRequest) -> ApiResult<HttpResponse> {
        let mut c = TcpStream::connect(self.0.local_addr()?)?;
        write!(
            c,
            "{} {} HTTP/1.1\r\nHost: {}\r\nX-Test-Account: {}\r\n",
            r.method,
            r.path,
            r.scope.host(),
            r.scope.account_id()
        )?;
        for (k, v) in r.headers {
            write!(c, "{k}: {v}\r\n")?
        }
        write!(c, "\r\n{}", r.body)?;
        c.shutdown(std::net::Shutdown::Write)?;
        let (mut s, _) = self.0.accept()?;
        let mut req = String::new();
        s.read_to_string(&mut req)?;
        let (status, body) = if req.starts_with("POST /graphql ") {
            assert!(req.contains("pullRequest") && req.contains("issue"));
            (200, json!({"data":{"repository":{"issue":{"number":9}}}}))
        } else if req.starts_with("GET /api/v3/repos/o/r/issues?page=1&per_page=100 ") {
            assert!(req.contains("Host: enterprise.invalid"));
            assert!(!req.contains("If-None-Match"));
            (200, json!([{"number":3}]))
        } else if req.contains("check-runs") {
            (
                200,
                json!({"check_runs":[{"id":7,"name":"build","workflow_id":42,"event":"push","status":"completed","conclusion":"cancelled"},{"id":8,"name":"build","workflow_id":42,"event":"push","status":"in_progress"},{"id":9,"name":"test","workflow_id":42,"event":"push","status":"completed","conclusion":"cancelled"}]}),
            )
        } else {
            assert!(req.starts_with("GET /repos/o/r/pulls?page=2&per_page=100 "));
            assert!(req.contains("Accept: application/vnd.github+json"));
            if req.contains("X-Test-Account: missing") {
                (304, json!(null))
            } else if req.contains("If-None-Match: v1") {
                assert!(req.contains("X-Test-Account: a"));
                (304, json!(null))
            } else if req.contains("X-Test-Account: b") {
                (403, json!({"message":"forbidden"}))
            } else {
                (200, json!([{"number":1}]))
            }
        };
        write!(s, "HTTP/1.1 {status} test\r\nETag: v1\r\n\r\n{body}")?;
        drop(s);
        let mut buf = String::new();
        c.read_to_string(&mut buf)?;
        let (head, data) = buf.split_once("\r\n\r\n").ok_or(ApiError::Malformed)?;
        let mut headers = vec![(
            "etag".into(),
            head.split("ETag: ")
                .nth(1)
                .ok_or(ApiError::Malformed)?
                .to_owned(),
        )];
        if status == 200 {
            headers.extend([
                ("X-RateLimit-Limit".into(), "100".into()),
                ("X-RateLimit-Remaining".into(), "9".into()),
                ("X-RateLimit-Reset".into(), "4102444800".into()),
            ])
        }
        Ok(HttpResponse {
            status: head[9..12].parse().map_err(|_| ApiError::Malformed)?,
            headers,
            body: data.as_bytes().to_vec(),
        })
    }
}
#[test]
fn scoped_revalidation_and_quota_under_real_loopback_http() -> Test {
    let mut api = GitHub::new(Local(TcpListener::bind("127.0.0.1:0")?));
    let a = AccountScope::new("api.github.com", "a")?;
    let q = Query::Pulls { page: 2 };
    let first = run(api.fetch(&a, "o/r", q.clone(), BackgroundPoll))?;
    assert_eq!(first[0]["number"], 1);
    assert!(matches!(
        run(api.fetch(&a, "o/r", q.clone(), BackgroundPoll)),
        Err(ApiError::Quota(_))
    ));
    assert_eq!(first, run(api.fetch(&a, "o/r", q.clone(), UserInitiated))?);
    assert_eq!(api.quota(&a).ok_or("quota")?.remaining, 9);
    for (name, code) in [("b", 403), ("missing", 304)] {
        let other = AccountScope::new("api.github.com", name)?;
        let err = run(api.fetch(&other, "o/r", q.clone(), BackgroundPoll));
        assert!(matches!(err,Err(ApiError::Status(n)) if n==code));
    }
    assert_eq!(
        run(api.fetch(&a, "o/r", Query::Batch { number: 9 }, UserInitiated))?["repository"]["issue"]
            ["number"],
        9
    );
    let runs = run(api.checks(&a, "o/r", "deadbeef", UserInitiated))?;
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[1].status, CheckRunStatus::Cancelled);
    let other = AccountScope::new("enterprise.invalid", "a")?;
    let issues = run(api.fetch(&other, "o/r", Query::Issues { page: 1 }, BackgroundPoll))?;
    assert_eq!(issues[0]["number"], 3);
    assert_eq!(runs[0].status, CheckRunStatus::InProgress);
    Ok(())
}

#[test]
fn a_queued_successor_without_a_timestamp_supersedes_old_cancelled_in_any_order() -> Test {
    struct Rows(Vec<serde_json::Value>);
    impl Http for Rows {
        async fn send(&self, _: HttpRequest) -> ApiResult<HttpResponse> {
            Ok(HttpResponse {
                status: 200,
                headers: vec![],
                body: json!({"check_runs":self.0}).to_string().into_bytes(),
            })
        }
    }
    let account = AccountScope::new("api.github.com", "fixture")?;
    let mut rows = vec![
        json!({"id":7,"name":"build","workflow_id":42,"run_attempt":2,"event":"push","started_at":"2026-09-01T12:00:00Z","status":"completed","conclusion":"cancelled"}),
        json!({"id":8,"name":"build","workflow_id":42,"run_attempt":2,"event":"push","status":"queued","started_at":null}),
        json!({"id":88,"name":"build","workflow_id":42,"run_attempt":1,"event":"push","status":"completed"}),
        json!({"id":9,"name":"lint","workflow_id":42,"event":"push","started_at":"2026-09-01T13:00:00Z","status":"completed","conclusion":"cancelled"}),
        json!({"id":11,"name":"lint","workflow_id":42,"event":"push","started_at":"2026-09-01T12:00:00Z","status":"in_progress"}),
    ];
    rows.push(rows[1].clone());
    for _ in 0..2 {
        let mut api = GitHub::new(Rows(rows.clone()));
        let runs = run(api.checks(&account, "o/r", "deadbeef", UserInitiated))?;
        assert_eq!(
            runs.iter()
                .map(|r| (r.run_id, r.status))
                .collect::<Vec<_>>(),
            [(8, CheckRunStatus::Queued), (9, CheckRunStatus::Cancelled)]
        );
        rows.reverse();
    }
    Ok(())
}
