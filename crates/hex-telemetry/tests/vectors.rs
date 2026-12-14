mod support;
use hex_core::{
    BasisPoints, CounterBasis as Basis, MeasurementSource as SourceKind, SampleId, TokenCounts,
};
use hex_telemetry::{local, quota::*, timing::*, usage::*};
use serde_json::{Value, json};
use support::*;
type Check<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
fn num(v: &Value) -> Check<u64> {
    v.as_u64().ok_or_else(|| "invalid number".into())
}
fn word(v: &Value) -> Check<&str> {
    v.as_str().ok_or_else(|| "invalid string".into())
}
fn run(id: &str) -> Check {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/z0-agent-vectors.json"))?;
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
        let mut key = request(name);
        let mut meter = UsageProjector::default();
        let mut before = None;
        let mut adjustment = None;
        let mut counts = None;
        for (seq, event) in events.iter().enumerate() {
            let (basis, quality, value) = match event.split(':').collect::<Vec<_>>().as_slice() {
                ["cum", n] => (Basis::Cumulative, SourceKind::Exact, n.parse()?),
                ["final", n] => (Basis::Final, SourceKind::Exact, n.parse()?),
                ["invoice", n] => {
                    before = Some(meter.ledger().total_output_tokens());
                    (Basis::InvoiceAdjustment, SourceKind::Exact, n.parse()?)
                }
                ["observed_only", n] => (Basis::Cumulative, SourceKind::ObservedLocal, n.parse()?),
                ["native_final" | "reimport_native", n] => {
                    (Basis::Final, SourceKind::Exact, n.parse()?)
                }
                ["final"] => {
                    key.counts = TokenCounts {
                        input: Some(num(&g["input"])?),
                        cache_read: Some(num(&g["cache_read_included"])?),
                        output: Some(num(&g["output"])?),
                        reasoning: Some(num(&g["reasoning_included"])?),
                        cache_read_included_in_input: true,
                        reasoning_included_in_output: true,
                        ..Default::default()
                    };
                    counts = Some(key.counts.normalize());
                    (Basis::Final, SourceKind::Exact, num(&g["output"])?)
                }
                _ => return Err(format!("unknown {event}").into()),
            };
            key.sample_id = Some(SampleId::new(seq.to_string()));
            key.basis = basis;
            key.measurement_source = quality;
            key.counts.output = Some(value);
            adjustment = Some(
                meter
                    .ingest(key.clone())
                    .map_err(|_| "meter")?
                    .billable_output_delta,
            );
        }
        let total = meter.ledger().total_output_tokens();
        return Ok(if let Some(c) = counts {
            json!({"input_uncached":c.uncached_input,"total":meter.record(&key).ok_or("record")?.counts.normalize().total})
        } else if let Some(n) = before {
            json!({"before_invoice":n,"adjustment":adjustment,"total":total})
        } else {
            json!({"total":total,"temporary":meter.ledger().total_temporary_observed_output()})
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
        let mut ids = hex_core::DeterministicIdGen::new(1, 1);
        let mut bots = std::collections::HashMap::new();
        let mut limits = QuotaBook::default();
        limits.ingest(
            Metric::Tokens,
            snap(
                target.clone(),
                SourceKind::Exact,
                Window {
                    remaining_units: Some(budget),
                    ..window(0)
                },
            ),
        );
        let view = limits.view(&target, at(0));
        assert!(!view.hard_skip);
        let mut held = hex_core::PoolBudget::new(
            target.clone(),
            view.available_units(Metric::Tokens)
                .ok_or("unknown units")?,
        );
        for event in events {
            let parts = event.split(':').collect::<Vec<_>>();
            let [bot, "reserve", amount] = parts.as_slice() else {
                return Err("reservation".into());
            };
            let units = amount.parse::<u64>()?;
            let id = *bots
                .entry(*bot)
                .or_insert_with(|| hex_core::BotId::generate(&mut ids));
            if let Err(e) = held.reserve(id, units) {
                assert!(matches!(
                    e,
                    hex_core::QuotaBudgetError::InsufficientUnits { .. }
                ));
            }
        }
        return Ok(json!({"reserved":held.reserved_units(),"admitted":held.admitted_count()}));
    }
    let mut now = g["now_s"].as_u64().unwrap_or_default();
    let mut book = QuotaBook::default();
    let mut reset = false;
    let mut schedule = vec![];
    for event in events {
        let mut identity = target.clone();
        let mut source = SourceKind::Exact;
        let mut w = window(now);
        match event.split(':').collect::<Vec<_>>().as_slice() {
            ["snapshot", host, account, reason] => {
                identity = scope(&format!("{host}:{account}"));
                w.enforcement = Enforcement::HardStop;
                w.remaining_units = Some(0);
                match *reason {
                    "expired" => {
                        w.observed_at = at(now - 10);
                        w.valid_until = at(now - 1);
                    }
                    "estimated_100pct" => {
                        source = SourceKind::Estimated;
                        w.remaining_units = None;
                        w.used_bps = Some(BasisPoints::FULL);
                    }
                    "hard_cap" => {}
                    _ => return Err("snapshot".into()),
                }
            }
            ["fresh", duration, used] => {
                let hours: u64 = if let Some(days) = duration.strip_suffix('d') {
                    days.parse::<u64>()? * 24
                } else {
                    duration.strip_suffix('h').ok_or("duration")?.parse()?
                };
                w.window_id = format!("{hours:06}");
                w.duration_secs = Some(hours * 3600);
                w.used_bps = BasisPoints::new(
                    used.strip_prefix("used_pct=")
                        .ok_or("percent")?
                        .parse::<u16>()?
                        * 100,
                );
            }
            ["fresh", duration, "hard_stop", r] => {
                w.duration_secs = Some(
                    duration
                        .strip_suffix('h')
                        .ok_or("duration")?
                        .parse::<u64>()?
                        * 3600,
                );
                w.enforcement = Enforcement::HardStop;
                w.remaining_units = Some(0);
                w.reset_at = Some(at(r.strip_prefix("reset=").ok_or("reset")?.parse()?));
            }
            ["tick", time] => {
                assert!(book.view(&target, at(now)).hard_skip);
                now = time.parse()?;
                reset = true;
                continue;
            }
            [kind @ ("estimate" | "exact"), pct] => {
                if *kind == "estimate" {
                    source = SourceKind::Estimated
                }
                w.used_bps = BasisPoints::new(
                    10000
                        - pct
                            .strip_prefix("remaining_pct=")
                            .ok_or("pct")?
                            .parse::<u16>()?
                            * 100,
                );
            }
            _ => return Err(format!("unknown {event}").into()),
        }
        book.ingest(Metric::Subscription, snap(identity, source, w));
        if book.view(&target, at(now)).hard_skip {
            schedule.push("skip_next");
        }
    }
    let v = book.view(&target, at(now));
    Ok(if reset {
        json!({"window":format!("{:?}",v.windows[0].freshness),"auto_resume":schedule.contains(&"resume")})
    } else if events.iter().any(|e| e.starts_with("exact:")) {
        let auth = v
            .windows
            .iter()
            .find(|s| s.snapshot.authoritative)
            .ok_or("authoritative")?;
        json!({"authoritative_remaining_pct":auth.window().remaining_bps().map(BasisPoints::whole_percent_floor),"hard_skip":v.hard_skip})
    } else if v.windows.len() > 1 {
        json!({"remaining_pct":v.windows.iter().map(|s|s.window().remaining_bps().map(BasisPoints::whole_percent_floor)).collect::<Vec<_>>(),"low":v.low,"interrupt":schedule.contains(&"interrupt")})
    } else {
        json!({"hard_skip":v.hard_skip})
    })
}
