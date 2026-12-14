//! Single-shot opt-ins. No tracing, ambient provider environment or raw diagnostics.
use super::*;
use std::io::Write;
const MODEL: &str = "deepseek-flash"; // Public model name, independent of any local model setting.
fn allowed(name: &str) -> Result<()> {
    if std::env::var(name).as_deref() != Ok("1") {
        return Err(Denied);
    }
    Ok(())
}
fn report(metrics: String) -> Result<()> {
    SecretRedactor::new()
        .inspect(&metrics)
        .map_err(|_| Denied)?;
    writeln!(std::io::stdout(), "\n{metrics}").map_err(|_| Unavailable)
}
fn binding(contents: &str) -> Result<HttpBinding> {
    let mut token = None;
    for line in contents.lines() {
        let line = line.trim();
        let Some((name, value)) = line.strip_prefix("export ").unwrap_or(line).split_once('=')
        else {
            continue;
        };
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
            .unwrap_or(value);
        match name.trim() {
            "DEEPSEEK_BASE_URL"
                if !matches!(
                    value.trim_end_matches('/'),
                    "https://api.deepseek.com" | "https://api.deepseek.com/v1"
                ) =>
            {
                return Err(Denied);
            }
            "DEEPSEEK_API_KEY"
                if token.is_none()
                    && value.len() >= 16
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)) =>
            {
                token = Some(value)
            }
            "DEEPSEEK_API_KEY" => return Err(Denied),
            _ => {}
        }
    }
    HttpBinding::https(
        Api::OpenAiChat,
        "https://api.deepseek.com/chat/completions",
        token.ok_or(Denied)?.to_owned(),
    )
}
#[test]
fn provider_binding_rejects_ambiguous_and_foreign_routes() {
    let line = "DEEPSEEK_API_KEY=synthetic-only-credential";
    assert!(binding(line).is_ok());
    assert!(binding(&format!("{line}\n{line}")).is_err());
    assert!(
        binding(&format!(
            "{line}\nDEEPSEEK_BASE_URL=https://example.invalid"
        ))
        .is_err()
    );
}

fn metric<T: ToString>(value: Option<T>) -> String {
    value
        .map(|v| v.to_string())
        .unwrap_or_else(|| "unknown".into())
}
fn ttft(o: &Outcome) -> Option<u64> {
    let id = o.host.claimed.as_ref()?.request;
    o.lane.ttft_ms(id)
}
#[tokio::test]
#[ignore = "D25 single HTTPS greeting"]
async fn llm() -> Result<()> {
    allowed("HEX_TEST_LIVE_LLM")?;
    let prepared = (|| {
        let data = Zeroizing::new(
            std::fs::read_to_string(
                "/Users/andyzheng/work/Dev/HuanKeBotAgent/.env.providers.local",
            )
            .map_err(|_| Denied)?,
        );
        let binding = binding(&data)?;
        setup(
            Transport::Http(binding),
            http(Api::OpenAiChat, MODEL),
            false,
            true,
        )
    })();
    let outcome = match prepared {
        Ok(case) => case.run().await,
        Err(e) => Err(e),
    };
    let Ok(o) = outcome else {
        report("OpenAI-compatible submitted=false".into())?;
        return Err(Unavailable);
    };
    let f = o.host.claimed.as_ref().ok_or(Denied)?;
    let counts = o
        .host
        .ledger
        .record_for(f.attempt, f.request, "test")
        .map(|r| r.counts);
    let total = counts.and_then(|c| c.normalize().total);
    let rate = o
        .lane
        .speed(f.request)
        .and_then(|s| {
            let wall = s.wall_ms_at(o.host.now());
            counts?
                .output
                .filter(|_| wall > 0)
                .map(|n| n as f64 * 1000.0 / wall as f64)
        })
        .map(|n| format!("{n:.2}"));
    report(format!(
        "OpenAI-compatible model={MODEL} submitted={} status={} ttft_ms={} total_tokens={} e2e_tok_s={}",
        o.observation.submitted,
        metric(o.observation.status),
        metric(ttft(&o)),
        metric(total),
        metric(rate)
    ))?;
    if o.result != Ok(Stop::Completed) || ttft(&o).is_none() {
        return Err(Unavailable);
    }
    Ok(())
}
async fn cli_once(acp: bool) -> Result<bool> {
    let route = Transport::Native(if acp {
        Installation::agy()?
    } else {
        Installation::codex()?
    });
    let case = if acp {
        setup(
            route,
            AcpBackend {
                initialize_id: 1,
                load_session: None,
            },
            true,
            true,
        )?
    } else {
        setup(route, CliBackend(CliVersion::CodexExecV1), false, true)?
    };
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(case.host.dir.path(), std::fs::Permissions::from_mode(0o500))
        .map_err(|_| Denied)?;
    let o = case.run().await?;
    let exit = o.cancel.group_exit();
    let complete = o.result == Ok(Stop::Completed);
    let group = exit.map_or(Cleanup::Unknown, |p| p.group);
    let empty = o
        .host
        .dir
        .path()
        .read_dir()
        .is_ok_and(|mut entries| entries.next().is_none());
    let protocol = if acp { "agy ACP-v1" } else { "codex exec-json" };
    report(format!(
        "{protocol} prompted={} ttft_ms={} complete={complete} exit={} signal={} reaped={} group={group:?} empty={empty}",
        o.observation.prompted,
        metric(ttft(&o)),
        metric(exit.and_then(|p| p.code)),
        metric(exit.and_then(|p| p.signal)),
        exit.is_some_and(|p| p.leader_reaped)
    ))?;
    Ok(complete
        && empty
        && ttft(&o).is_some()
        && exit.is_some_and(|p| p.code == Some(0) && p.group == Cleanup::Confirmed))
}
#[tokio::test]
#[ignore = "D25 one prompt per installed subscription"]
async fn cli() -> Result<()> {
    allowed("HEX_TEST_LIVE_CLI")?;
    let mut passed = true;
    for acp in [false, true] {
        match cli_once(acp).await {
            Ok(ok) => passed &= ok,
            Err(_) => {
                passed = false;
                report(format!(
                    "{} prompted=false",
                    if acp { "agy" } else { "codex" }
                ))?
            }
        }
    }
    if !passed {
        return Err(Unavailable);
    }
    Ok(())
}
