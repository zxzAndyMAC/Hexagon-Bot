use hex_core::{AttemptEpoch, BotId, DeterministicIdGen, SessionId, TurnId};
use hex_telemetry::{local, quota::*, timing::*, usage::*};
use serde_json::{Value, json};
type Check<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
fn num(v: &Value) -> Check<u64> {
    v.as_u64().ok_or_else(|| "invalid number".into())
}
fn word(v: &Value) -> Check<&str> {
    v.as_str().ok_or_else(|| "invalid string".into())
}
fn run(id: &str) -> Check {
    let fixture: Value = serde_json::from_str(include_str!(
        "../../hex-agent/tests/fixtures/z0-agent-vectors.json"
    ))?;
    assert_eq!(fixture["schema_version"], 1);
    assert_eq!(fixture["fixture"], "Z0-AGENT");
    let cases = fixture["cases"].as_array().ok_or("cases")?;
    let mut required = std::collections::BTreeSet::new();
    for (prefix, n) in [
        ('A', 7),
        ('E', 10),
        ('F', 11),
        ('W', 6),
        ('M', 5),
        ('T', 15),
    ] {
        for i in 1..=n {
            required.insert(format!("{prefix}{i:02}"));
        }
    }
    for c in cases {
        assert!(required.remove(word(&c["id"])?), "unknown or repeated case");
        assert!(!c["expect"].as_object().ok_or("expect")?.is_empty());
    }
    assert!(required.is_empty(), "missing {required:?}");
    let c = cases.iter().find(|c| c["id"] == id).ok_or("case")?;
    let g = &c["given"];
    let events = c["events"]
        .as_array()
        .ok_or("events")?
        .iter()
        .map(word)
        .collect::<Check<Vec<_>>>()?;
    assert!(!events.is_empty());
    let actual = telemetry(g, &events)?;
    assert_eq!(actual, c["expect"], "{id}");
    Ok(())
}
macro_rules! vectors { ($($name:ident),*)=>{$(#[test]fn $name()->Check{run(&stringify!($name).to_ascii_uppercase())})*};}
vectors!(
    t01, t02, t03, t04, t05, t06, t07, t08, t09, t10, t11, t12, t13, t14, t15
);

fn request(name: &str) -> UsageRecord {
    let mut ids = DeterministicIdGen::new(1, 1);
    UsageRecord {
        host: 1,
        billing_scope: 1,
        session_id: SessionId::generate(&mut ids),
        bot_id: BotId::generate(&mut ids),
        turn_id: TurnId::generate(&mut ids),
        epoch: AttemptEpoch::initial(),
        attempt: 1,
        request: name.into(),
        counter_domain: 0,
    }
}
fn scope(name: &str) -> BillingScope {
    let (host, account) = name.split_once(':').unwrap_or(("local", name));
    BillingScope {
        host: if host == "local" { 1 } else { 2 },
        account_key: account.bytes().next().map(u64::from),
        provider: 1,
        project: 1,
        pool_kind: 1,
        model_set: 1,
    }
}
struct Probe {
    calls: usize,
}
impl QuotaSource for Probe {
    fn capability(&self) -> Capability {
        Capability::SessionResume
    }
    fn collect(&mut self, _: &BillingScope) -> Result<Vec<QuotaSnapshot>, ProbeError> {
        self.calls += 1;
        Ok(vec![])
    }
}
fn rate(r: Option<f64>) -> Value {
    r.map_or(Value::Null, |n| {
        assert_eq!(n.fract(), 0.0);
        json!(n as u64)
    })
}
fn telemetry(g: &Value, events: &[&str]) -> Check<Value> {
    if let Some(name) = g["request"].as_str() {
        let key = request(name);
        let mut meter = UsageProjector::default();
        let mut before = None;
        let mut adjustment = None;
        let mut counts = None;
        for (seq, event) in events.iter().enumerate() {
            let (basis, quality, value) = match event.split(':').collect::<Vec<_>>().as_slice() {
                ["cum", n] => (Basis::Cumulative, Quality::Protocol, n.parse()?),
                ["final", n] => (Basis::Final, Quality::Protocol, n.parse()?),
                ["invoice", n] => {
                    before = Some(meter.total(&key));
                    (Basis::Final, Quality::Invoice, n.parse()?)
                }
                ["observed_only", n] => (Basis::Final, Quality::Observed, n.parse()?),
                ["native_final" | "reimport_native", n] => {
                    (Basis::Final, Quality::Native, n.parse()?)
                }
                ["final"] => {
                    let c = Counts::inclusive(
                        num(&g["input"])?,
                        num(&g["cache_read_included"])?,
                        num(&g["output"])?,
                        num(&g["reasoning_included"])?,
                    )
                    .ok_or("counts")?;
                    counts = Some(c);
                    (Basis::Final, Quality::Protocol, c.total().try_into()?)
                }
                _ => return Err(format!("unknown {event}").into()),
            };
            adjustment = meter.ingest(
                &key,
                Sample {
                    basis,
                    quality,
                    seq: seq as u64,
                    value,
                    source: quality as u64,
                    replay: false,
                },
            );
        }
        let total = meter.total(&key);
        return Ok(if let Some(c) = counts {
            json!({"input_uncached":c.input,"total":total})
        } else if let Some(n) = before {
            json!({"before_invoice":n,"adjustment":adjustment,"total":total})
        } else {
            json!({"total":total,"temporary":meter.temporary(&key)})
        });
    }
    if let Some(ms) = g["dispatch_ms"].as_u64() {
        let mut clock = Generation::new(ms);
        for event in events {
            let parts = event.split(':').collect::<Vec<_>>();
            let phase = match parts.as_slice() {
                ["phase", _] => Phase::FirstEvent,
                ["generation_start" | "generation_resume", _] => Phase::Generation,
                ["visible", _, n] => Phase::Visible(n.parse()?),
                ["output", _, n] => Phase::Output(n.parse()?),
                ["tool" | "tool_start", _] => Phase::Begin(Wait::BlockingTool(1)),
                ["tool_end", _] => Phase::End(Wait::BlockingTool(1)),
                ["parallel_tool_start" | "parallel_tool_end", _] => Phase::ParallelTool,
                ["permission_pending", _] => Phase::Begin(Wait::Permission),
                ["permission_granted", _] => Phase::End(Wait::Permission),
                ["stop" | "complete", _] => Phase::Stop,
                _ => return Err(format!("unknown {event}").into()),
            };
            clock.record(parts[1].parse()?, phase);
        }
        let m = clock.metrics();
        return Ok(if m.ttft_ms.is_some() {
            json!({"ttft_ms":m.ttft_ms,"active_ms":m.active_generation_ms,"visible_tok_s":rate(m.visible_tok_s),"live_tok_s":rate(m.live_tok_s)})
        } else if m.live_tok_s.is_none() {
            json!({"ttft_ms":m.ttft_ms,"visible_tok_s":rate(m.visible_tok_s)})
        } else if events.iter().any(|e| e.starts_with("permission_pending:")) {
            json!({"active_ms":m.active_generation_ms,"wall_ms":m.wall_ms,"live_tok_s":rate(m.live_tok_s)})
        } else {
            json!({"live_tok_s":rate(m.live_tok_s),"active_ms":m.active_generation_ms})
        });
    }
    if g["source"] == "local" {
        assert_eq!(g["counters"], "timedOutputTokens:timedDurationMs");
        let mut counter = TimedRate::default();
        let mut rates = vec![];
        for event in events {
            let parts = event.split(':').collect::<Vec<_>>();
            let ["sample", t, d] = parts.as_slice() else {
                return Err("sample".into());
            };
            rates.push(rate(counter.sample(t.parse()?, d.parse()?)));
        }
        assert_eq!(rates.len(), 3);
        return Ok(
            json!({"before_reset_estimate_tok_s":rates[1],"after_reset_estimate_tok_s":rates[2]}),
        );
    }
    if g["probe_requires"] == "session_resume" {
        let mut source = Probe { calls: 0 };
        let mut reason = None;
        let mut inference_failure = false;
        for event in events {
            assert_eq!(*event, "collect");
            let e = probe(&mut source, &scope("a"))
                .err()
                .ok_or("unsafe probe accepted")?;
            inference_failure |= !matches!(
                e,
                ProbeError::SideEffectRisk
                    | ProbeError::CapabilityMissing
                    | ProbeError::ScopeUnknown
                    | ProbeError::Busy
            );
            reason = Some(e);
        }
        return Ok(
            json!({"probe_calls":source.calls,"reason":format!("{:?}",reason.ok_or("expected rejection")?),"inference_failure":inference_failure}),
        );
    }
    if let Some(device) = g["device"].as_str() {
        let mut scanner = local::Scanner::new(device.strip_prefix('d').ok_or("device")?.parse()?);
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("history.jsonl");
        let mut accounts = vec![word(&g["signed_in"])?];
        #[derive(PartialEq, Eq, Hash)]
        enum Bucket<'a> {
            Machine(u64),
            Account(&'a str),
        }
        let mut imports = std::collections::HashMap::<Bucket<'_>, u128>::new();
        for event in events {
            match event.split(':').collect::<Vec<_>>().as_slice() {
                ["import", "prior_unbound", n] => {
                    let row = json!({"type":"assistant","message":{"id":"prior","usage":{"output_tokens":n.parse::<u64>()?}}});
                    std::fs::write(&file, format!("{row}\n"))?;
                    for change in
                        scanner.scan(local::Source::Claude, &file, &dir.path().join("cache"))?
                    {
                        let bucket = Bucket::Machine(change.entry.host);
                        *imports.entry(bucket).or_default() += change.entry.counts.total();
                    }
                }
                ["login", name] => accounts.push(*name),
                _ => return Err(format!("unknown {event}").into()),
            }
        }
        return Ok(
            json!({"assigned_to_new":imports.get(&Bucket::Account(accounts[0])).copied().unwrap_or_default(),"assigned_to_other":imports.get(&Bucket::Account(accounts[1])).copied().unwrap_or_default(),"unattributed":scanner.unattributed()}),
        );
    }
    let target = scope(word(&g["scope"])?);
    if let Some(budget) = g["budget_units"].as_u64() {
        // Independent single-writer fixture. Only reserve against a quantitative budget.
        let mut held = std::collections::HashMap::new();
        let mut limits = QuotaBook::default();
        limits.ingest(QuotaSnapshot::new(
            target.clone(),
            Source::Provider,
            Window {
                id: 1,
                metric: Metric::Tokens,
                duration_s: None,
                reset_s: None,
                observed_s: 0,
                valid_until_s: 60,
                remaining_bps: None,
                remaining_units: Some(budget),
                enforcement: Enforcement::Informational,
            },
        ));
        for event in events {
            let parts = event.split(':').collect::<Vec<_>>();
            let [bot, "reserve", amount] = parts.as_slice() else {
                return Err("reservation".into());
            };
            let units = amount.parse::<u64>()?;
            let view = limits.view(&target, 0);
            if !view.hard_skip
                && held.values().sum::<u64>() + units
                    <= view
                        .available_units(Metric::Tokens)
                        .ok_or("unknown units")?
            {
                held.insert((target.clone(), *bot), units);
            }
        }
        return Ok(json!({"reserved":held.values().sum::<u64>(),"admitted":held.len()}));
    }
    let mut now = g["now_s"].as_u64().unwrap_or_default();
    let mut book = QuotaBook::default();
    let mut reset = false;
    let mut schedule = vec![];
    for event in events {
        let mut identity = target.clone();
        let mut source = Source::Provider;
        let mut w = Window {
            id: 0,
            metric: Metric::Subscription,
            duration_s: None,
            reset_s: None,
            observed_s: now,
            valid_until_s: now + 60,
            remaining_units: None,
            remaining_bps: None,
            enforcement: Enforcement::Informational,
        };
        match event.split(':').collect::<Vec<_>>().as_slice() {
            ["snapshot", host, account, reason] => {
                identity = scope(&format!("{host}:{account}"));
                w.enforcement = Enforcement::ConfirmedHardStop;
                match *reason {
                    "expired" => {
                        w.observed_s = now - 10;
                        w.valid_until_s = now - 1;
                    }
                    "estimated_100pct" => {
                        source = Source::Estimate;
                        w.remaining_bps = Some(0);
                    }
                    "hard_cap" => {}
                    _ => return Err("snapshot".into()),
                }
            }
            ["fresh", duration, used] => {
                w.id = if let Some(days) = duration.strip_suffix('d') {
                    days.parse::<u64>()? * 24
                } else {
                    duration.strip_suffix('h').ok_or("duration")?.parse()?
                };
                w.duration_s = Some(w.id * 3600);
                w.remaining_bps = Some(
                    10000
                        - used
                            .strip_prefix("used_pct=")
                            .ok_or("percent")?
                            .parse::<u16>()?
                            * 100,
                );
            }
            ["fresh", duration, "hard_stop", r] => {
                w.duration_s = Some(
                    duration
                        .strip_suffix('h')
                        .ok_or("duration")?
                        .parse::<u64>()?
                        * 3600,
                );
                w.enforcement = Enforcement::ConfirmedHardStop;
                w.reset_s = Some(r.strip_prefix("reset=").ok_or("reset")?.parse()?);
            }
            ["tick", time] => {
                assert!(book.view(&target, now).hard_skip);
                now = time.parse()?;
                reset = true;
                continue;
            }
            [kind @ ("estimate" | "exact"), pct] => {
                if *kind == "estimate" {
                    source = Source::Estimate
                }
                w.remaining_bps = Some(
                    pct.strip_prefix("remaining_pct=")
                        .ok_or("pct")?
                        .parse::<u16>()?
                        * 100,
                );
            }
            _ => return Err(format!("unknown {event}").into()),
        }
        book.ingest(QuotaSnapshot::new(identity, source, w));
        if book.view(&target, now).hard_skip {
            schedule.push("skip_next");
        }
    }
    let v = book.view(&target, now);
    Ok(if reset {
        json!({"window":format!("{:?}",v.windows[0].1),"auto_resume":schedule.contains(&"resume")})
    } else if events.iter().any(|e| e.starts_with("exact:")) {
        let auth = v
            .windows
            .iter()
            .find(|(s, _)| s.authoritative)
            .ok_or("authoritative")?;
        json!({"authoritative_remaining_pct":auth.0.window.remaining_bps.map(|n|n/100),"hard_skip":v.hard_skip})
    } else if v.windows.len() > 1 {
        json!({"remaining_pct":v.windows.iter().map(|(s,_)|s.window.remaining_bps.map(|n|n/100)).collect::<Vec<_>>(),"low":v.low,"interrupt":schedule.contains(&"interrupt")})
    } else {
        json!({"hard_skip":v.hard_skip})
    })
}
