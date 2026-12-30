//! Conversation commit and usage intent are atomic. Copy intents to the
//! independent ledger before acknowledging them. Replays dedupe by attempt.
use super::*;
use crate::telemetry_store::Telemetry;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Sample {
    pub attempt: String,
    #[serde(default)]
    pub point: Option<Point>,
    pub session: SessionId,
    pub workspace: Option<WorkspaceScopeId>,
    pub bot: BotId,
    pub group: Option<GroupId>,
    pub backend: BackendId,
    pub model: String,
    pub at: SafeU64,
    pub input: SafeU64,
    pub output: SafeU64,
    // Older snapshots lack a separate numerator. Never infer speed from a late bill.
    #[serde(default)]
    pub speed_output: Option<SafeU64>,
    pub active: SafeU64,
    pub ttft: SafeU64,
}
record!(Sample, String, attempt);
#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Point {
    pub attempt_id: uuid::Uuid,
    pub request_id: uuid::Uuid,
    pub draft: bool,
    pub seq: i64,
    pub input_delta: i64,
    pub output_delta: i64,
    #[serde(default)]
    pub inclusive: bool,
    #[serde(default)]
    pub late: bool,
    pub cache_read: Option<SafeU64>,
    pub cache_write: Option<SafeU64>,
    pub source: MeasurementSource,
}
impl Point {
    pub fn key(&self) -> String {
        format!(
            "{}/{}/{}/{}",
            self.attempt_id, self.request_id, self.draft, self.seq
        )
    }
}

// Rates are ephemeral, unlike usage intents. Each live lane owns one
// contribution on the single SQLite writer, atomically with its turn.
pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "DELETE FROM wire_records WHERE kind='Latest';
       CREATE TEMP TABLE live_rates(turn TEXT PRIMARY KEY, tick TEXT NOT NULL);",
    )?;
    Ok(())
}
pub(super) fn publish(db: &Connection, id: &TurnId, tick: UsageMicroCardTick) -> Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO live_rates VALUES(?,?)",
        rusqlite::params![id.as_str(), json(&tick)?],
    )?;
    Ok(())
}
pub(super) fn stop(db: &Connection, id: &TurnId) -> Result<()> {
    db.execute("DELETE FROM live_rates WHERE turn=?", [id.as_str()])?;
    Ok(())
}
pub(super) fn tick(db: &Connection) -> Result<UsageMicroCardTick> {
    let mut stmt = db.prepare("SELECT tick FROM live_rates ORDER BY rowid")?;
    let mut current = UsageMicroCardTick {
        live_tok_per_sec: 0.,
        primary_backend_id: None,
        primary_backend_name: None,
        primary_remaining_percent: None,
        measurement_source: MeasurementSource::Estimated,
        timestamp_ms: SafeU64::ZERO,
    };
    let mut rate = 0.;
    let mut estimated = false;
    for row in stmt.query_map([], |r| r.get(0))? {
        current = decode(row?)?;
        rate += current.live_tok_per_sec;
        estimated |= current.measurement_source == MeasurementSource::Estimated;
    }
    current.live_tok_per_sec = rate;
    if estimated {
        current.measurement_source = MeasurementSource::Estimated;
    }
    Ok(current)
}
pub(super) fn notify(store: &Store, ledger: &Telemetry) {
    let store = store.clone();
    ledger.actor().try_post(move |db| {
        // Contention or shutdown leaves the outbox for the next wake/report.
        let _ = drain(&store, db);
    });
}
// A terminal usage frame can precede the redactor's first committed text.
pub(super) fn finish_visible_timing(
    store: &Store,
    ledger: &Telemetry,
    key: String,
    ttft: SafeU64,
    active: SafeU64,
) {
    let store = store.clone();
    ledger.actor().try_post(move |db| {
        if drain(&store, db).is_ok() {
            let _ = fill_visible_timing(db, &key, ttft, active);
        }
    });
}

fn fill_visible_timing(db: &Connection, key: &str, ttft: SafeU64, active: SafeU64) -> Result<()> {
    db.execute(
        "UPDATE wire_usage SET body=json_set(body,'$.ttft',?2,'$.active',?3)
         WHERE attempt=?1 AND json_extract(body,'$.ttft')=0 AND json_extract(body,'$.point.late')=0",
        rusqlite::params![key, ttft.get() as i64, active.get() as i64],
    )?;
    Ok(())
}

fn drain(store: &Store, db: &mut Connection) -> Result<()> {
    let mut pending = store.db.call(|db| Sample::all(db))?;
    if pending.is_empty() {
        return Ok(());
    }
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS wire_usage(
           attempt TEXT PRIMARY KEY,ts INTEGER NOT NULL,body TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS wire_time ON wire_usage(ts);",
    )?;
    let mut keys = vec![];
    // Usage records store signed differences. The reporting projection
    // stores the latest absolute request snapshot, never the sum of snapshots.
    pending.sort_by_key(|s| s.point.as_ref().map(|p| p.seq));
    for sample in pending {
        write_sample(&tx, &sample)?;
        keys.push(sample.attempt);
    }
    tx.commit()?;
    store.db.write(move |db| {
        for key in keys {
            db.execute(
                "DELETE FROM wire_records WHERE kind=? AND id=?",
                [Sample::NAME, &key],
            )?;
        }
        Ok(())
    })
}
#[derive(Default)]
struct Sum {
    micro_usd: u128,
    generated: u64,
    has_window: bool,
    input: u64,
    output: u64,
    active: u64,
    ttft: u64,
    ttft_n: u64,
    read: u64,
    write: u64,
    estimated: bool,
    observed: bool,
}
impl Sum {
    fn usd(&self) -> f64 {
        self.micro_usd as f64 / 1_000_000.
    }
    fn add(&mut self, r: &Sample, amount: u64) -> Result<()> {
        self.micro_usd += u128::from(amount);
        let add = |a: u64, v: SafeU64| {
            safe(a)?
                .checked_add(v.get())
                .map(|n| n.get())
                .ok_or(Error::Rpc(ErrorCode::SafeIntegerOverflow))
        };
        self.input = add(self.input, r.input)?;
        self.output = add(self.output, r.output)?;
        self.generated = add(self.generated, r.generated())?;
        self.has_window |= r.active != SafeU64::ZERO || r.point.as_ref().is_none_or(|p| !p.late);
        self.active = add(self.active, r.active)?;
        self.ttft = add(self.ttft, r.ttft)?;
        if let Some(p) = &r.point {
            self.read = add(self.read, p.cache_read.unwrap_or(SafeU64::ZERO))?;
            self.write = add(self.write, p.cache_write.unwrap_or(SafeU64::ZERO))?;
            self.estimated |= p.source == MeasurementSource::Estimated;
            self.observed |= p.source == MeasurementSource::ObservedLocal;
        } else {
            self.estimated = true
        }
        self.ttft_n += u64::from(r.ttft.get() > 0);
        Ok(())
    }
    fn average_ttft(&self) -> u64 {
        self.ttft.checked_div(self.ttft_n).unwrap_or(0)
    }
    fn hit_ratio(&self) -> f64 {
        let eligible = self.input.saturating_sub(self.write);
        if eligible == 0 {
            0.
        } else {
            self.read as f64 / eligible as f64
        }
    }
    fn speed(&self) -> f64 {
        if self.active == 0 {
            0.
        } else {
            self.generated as f64 * 1000. / self.active as f64
        }
    }
}
fn key(s: &Sample, d: UsageAttributionDimension) -> String {
    if s.point.as_ref().is_some_and(|p| p.draft) && d != UsageAttributionDimension::BackendModel {
        return format!("draft/{}", s.session);
    }
    match d {
        UsageAttributionDimension::BackendModel => format!("{}/{}", s.backend, s.model),
        UsageAttributionDimension::BotOrGroup => s
            .group
            .as_ref()
            .map_or_else(|| s.bot.to_string(), ToString::to_string),
        UsageAttributionDimension::SessionWorkspace => format!(
            "{}/{}",
            s.session,
            s.workspace.as_ref().map_or("unbound", |w| w.as_str())
        ),
    }
}
#[derive(Clone, Copy, PartialOrd, Ord, PartialEq, Eq)]
enum Charge {
    Unknown,
    Local,
    Included,
    Metered,
}
fn charges(db: &Connection, from: u64, until: u64) -> Result<BTreeMap<String, (Charge, u64)>> {
    let mut q =
        db.prepare("SELECT request,source,actual FROM turn_spend WHERE at BETWEEN ? AND ?")?;
    let mut rows = q.query([from as i64, until as i64])?;
    let mut out = BTreeMap::new();
    while let Some(r) = rows.next()? {
        let item = match (r.get::<_, String>(1)?.as_str(), r.get::<_, Option<i64>>(2)?) {
            ("local", _) => (Charge::Local, 0),
            ("subscription", _) => (Charge::Included, 0),
            ("api", Some(n)) if n >= 0 => (Charge::Metered, n as u64),
            ("api", None) => (Charge::Unknown, 0),
            _ => return Err(Error::Invalid),
        };
        out.insert(r.get(0)?, item);
    }
    Ok(out)
}
struct Report {
    wire: UsageReport,
    // The wire billing mode cannot distinguish local from a zero-rate API.
    charges: Vec<Charge>,
    unpriced: Vec<Unpriced>,
}
#[derive(Serialize)]
struct Unpriced {
    row_key: String,
    input_tokens: SafeU64,
    output_tokens: SafeU64,
    cache_read_tokens: SafeU64,
    cache_write_tokens: SafeU64,
    active_generation_ms: SafeU64,
    avg_tok_per_sec: f64,
    source: MeasurementSource,
    billing: &'static str,
    usd: Option<f64>,
}
impl HostServices {
    pub(in crate::transport) fn default_production_quota_source_factory(
        &self,
        providers: Providers,
        v2_root: std::path::PathBuf,
    ) -> crate::telemetry_store::collectors::QuotaSourceFactory {
        crate::telemetry_store::collectors::default_production_quota_source_factory(
            self.home_dir(),
            v2_root,
            std::env::var_os("HEXAGON_CLAUDE_STATUS_LINE").as_deref(),
            move |pool| {
                let route = providers.route(&BackendId::new(pool.to_string()))?;
                if route.native() != Some(crate::platform::Agent::Agy)
                    || route.pool != pool.to_string()
                {
                    return None;
                }
                route.live_probe().cloned()
            },
        )
    }
}

impl Kernel {
    pub(super) fn refresh_quota_windows(
        &self,
        backend_id: Option<BackendId>,
    ) -> Result<QueryResponse> {
        let mut updated_any = false;
        for route in self
            .providers
            .all()
            .iter()
            .filter(|r| backend_id.as_ref().is_none_or(|id| id == &r.id))
        {
            if let Ok(pool) = route.pool.parse::<uuid::Uuid>()
                && self.providers.valid_now(&route.id).is_ok()
                && self
                    .providers
                    .route(&route.id)
                    .is_some_and(|r| Arc::ptr_eq(route, &r))
            {
                let provider = route
                    .native()
                    .map(crate::platform::Agent::binary)
                    .unwrap_or(match route.api {
                        hex_agent::Api::AnthropicMessages => "anthropic",
                        hex_agent::Api::OpenAiChat | hex_agent::Api::OpenAiResponses => "openai",
                    });
                if let Ok(crate::telemetry_store::collectors::RefreshOutcome::Updated { .. }) = self
                    .quota_collector
                    .refresh_pool(&self.telemetry, pool, provider)
                {
                    updated_any = true;
                }
            }
        }
        if updated_any {
            self.changes.notify();
        }
        w3_runtime::quota(self, backend_id)
    }
    pub(super) fn live_meter(&self) -> Result<(UsageMicroCardTick, Option<QuotaSnapshot>)> {
        // Read each actor separately. Never wait on telemetry from a main DB transaction.
        let mut current = self.store.db.call(|db| tick(db))?;
        let route = match &current.primary_backend_id {
            Some(id) => self.providers.route(id),
            None => self.providers.all().into_iter().next(),
        };
        let Some(route) = route else {
            return Ok((current, None));
        };
        let quota = self.quota_for(&route)?;
        if let Some(q) = &quota {
            current.primary_backend_id = Some(route.id.clone());
            current.primary_backend_name = Some(route.model.clone());
            current.primary_remaining_percent = q.remaining_percent;
            current.timestamp_ms = current.timestamp_ms.max(q.freshness_at_ms);
        }
        Ok((current, quota))
    }
    pub(super) fn usage(
        &self,
        window: UsageWindow,
        dimension: UsageAttributionDimension,
    ) -> Result<UsageReport> {
        let mut report = self.report(window, dimension)?.wire;
        let mut rows = std::mem::take(&mut report.attribution);
        // At most 61, 25, 8 or 31 inclusive buckets. Charge the full series,
        // sparkline and KPI before selecting rows. Exports use the uncut report.
        let budget = FrameBudget::for_shell(
            &R::UsageReport {
                report: Box::new(report.clone()),
            },
            FRAME_PAYLOAD_BUDGET,
        )?;
        rows.sort_by_key(|r| std::cmp::Reverse(r.input_tokens.get() + r.output_tokens.get()));
        report.attribution = budget.take_vec(rows)?;
        Ok(report)
    }
    fn report(&self, window: UsageWindow, dimension: UsageAttributionDimension) -> Result<Report> {
        let (current, primary_quota) = self.live_meter()?;
        let store = self.store.clone();
        let generated_at_ms = now()?;
        let hours = match window {
            UsageWindow::OneHour => 1,
            UsageWindow::TwentyFourHours => 24,
            UsageWindow::SevenDays => 168,
            UsageWindow::ThirtyDays => 720,
        };
        let bucket = match hours {
            1 => 60_000,
            24 => 3_600_000,
            _ => 86_400_000,
        };
        let from = generated_at_ms.get().saturating_sub(hours * 3600000);
        self.telemetry.actor().call(move |db| {
            drain(&store, db)?;
            let mut costs = store
                .db
                .call(move |main| charges(main, from, generated_at_ms.get()))?;
            let mut all = Sum::default();
            let mut time = BTreeMap::<u64, Sum>::new();
            let mut rows = BTreeMap::<(String, Charge), (Sample, Sum)>::new();
            if db.table_exists(None, "wire_usage")? {
                let mut stmt = db.prepare(
                    "SELECT body FROM wire_usage WHERE ts BETWEEN ? AND ? ORDER BY ts,rowid",
                )?;
                for row in
                    stmt.query_map([from as i64, generated_at_ms.get() as i64], |r| r.get(0))?
                {
                    let sample: Sample = decode(row?)?;
                    // wire_usage contains one cumulative record per request, including late revisions.
                    let (billing, amount) =
                        sample
                            .point
                            .as_ref()
                            .map_or((Charge::Included, 0), |point| {
                                costs
                                    .remove(&point.request_id.to_string())
                                    .unwrap_or((Charge::Unknown, 0))
                            });
                    all.add(&sample, amount)?;
                    time.entry(sample.at.get() / bucket * bucket)
                        .or_default()
                        .add(&sample, amount)?;
                    let key = (key(&sample, dimension), billing);
                    if let Some((_, sum)) = rows.get_mut(&key) {
                        sum.add(&sample, amount)?;
                    } else {
                        let mut sum = Sum::default();
                        sum.add(&sample, amount)?;
                        rows.insert(key, (sample, sum));
                    }
                }
            }
            let mut series = vec![];
            let mut spark = vec![];
            for (start, sum) in time {
                // A bucket containing only post-fence corrections contributes
                // tokens to the series but never creates a synthetic speed.
                if sum.has_window {
                    spark.push(sum.speed());
                }
                series.push(UsageSeriesPoint {
                    bucket_start_ms: safe(start)?,
                    input_tokens: safe(sum.input)?,
                    output_tokens: safe(sum.output)?,
                    cache_read_tokens: safe(sum.read)?,
                    estimated_cost_usd: sum.usd(),
                });
            }
            let mut attribution = vec![];
            let mut charges = vec![];
            let mut unpriced = vec![];
            // A transport may disconnect before a usage frame. There is no token sample to invent.
            let missing = costs
                .values()
                .filter(|(kind, _)| *kind == Charge::Unknown)
                .count();
            if missing > 0 {
                unpriced.push(Unpriced {
                    row_key: format!("unreported/{missing}"),
                    input_tokens: SafeU64::ZERO,
                    output_tokens: SafeU64::ZERO,
                    cache_read_tokens: SafeU64::ZERO,
                    cache_write_tokens: SafeU64::ZERO,
                    active_generation_ms: SafeU64::ZERO,
                    avg_tok_per_sec: 0.,
                    source: MeasurementSource::Estimated,
                    billing: "unknown_pricing",
                    usd: None,
                });
            }
            for ((row_key, charge), (r, sum)) in rows {
                let source = if sum.estimated {
                    MeasurementSource::Estimated
                } else if sum.observed {
                    MeasurementSource::ObservedLocal
                } else {
                    MeasurementSource::Exact
                };
                // BillingMode in the frozen wire schema lacks UnknownPricing.
                // Include unpriced requests in totals and lossless exports.
                if charge == Charge::Unknown {
                    unpriced.push(Unpriced {
                        row_key,
                        input_tokens: safe(sum.input)?,
                        output_tokens: safe(sum.output)?,
                        cache_read_tokens: safe(sum.read)?,
                        cache_write_tokens: safe(sum.write)?,
                        active_generation_ms: safe(sum.active)?,
                        avg_tok_per_sec: sum.speed(),
                        source,
                        billing: "unknown_pricing",
                        usd: None,
                    });
                    continue;
                }
                let by_session = dimension == UsageAttributionDimension::SessionWorkspace;
                let by_backend = dimension == UsageAttributionDimension::BackendModel;
                charges.push(charge);
                attribution.push(UsageAttributionRow {
                    dimension,
                    label: if charge == Charge::Local {
                        format!("Local · {row_key}")
                    } else {
                        row_key.clone()
                    },
                    row_key,
                    session_id: by_session.then_some(r.session),
                    backend_id: by_backend.then_some(r.backend),
                    model_id: by_backend.then_some(r.model),
                    workspace_display_name: r
                        .workspace
                        .filter(|_| by_session)
                        .map(|w| w.into_inner()),
                    input_tokens: safe(sum.input)?,
                    output_tokens: safe(sum.output)?,
                    cache_read_tokens: safe(sum.read)?,
                    cache_hit_ratio: sum.hit_ratio(),
                    avg_tok_per_sec: sum.speed(),
                    active_generation_ms: safe(sum.active)?,
                    billing: if charge == Charge::Included {
                        BillingMode::SubscriptionIncluded {
                            estimated_usd: Some(0.),
                        }
                    } else {
                        BillingMode::ApiMeteredUsd { usd: sum.usd() }
                    },
                    source,
                });
            }
            let kpi = UsageKpiSummary {
                live_tok_per_sec: current.live_tok_per_sec,
                live_tok_per_sec_sparkline: spark,
                total_input_tokens: safe(all.input)?,
                total_output_tokens: safe(all.output)?,
                total_active_generation_ms: safe(all.active)?,
                total_cache_read_tokens: safe(all.read)?,
                total_cache_write_tokens: safe(all.write)?,
                estimated_cost_usd: all.usd(),
                cost_source: MeasurementSource::Estimated,
                primary_quota,
                cache_hit_ratio: all.hit_ratio(),
                avg_ttft_ms: safe(all.average_ttft())?,
            };
            Ok(Report {
                charges,
                wire: UsageReport {
                    window,
                    generated_at_ms,
                    kpi,
                    series,
                    attribution,
                },
                unpriced,
            })
        })
    }
    pub(super) fn export_usage(
        &self,
        window: UsageWindow,
        format: UsageExportFormat,
    ) -> Result<UsageExportPayload> {
        let Report {
            wire: report,
            charges,
            unpriced,
        } = self.report(window, UsageAttributionDimension::BackendModel)?;
        let (ext, mime, content) = match format {
            UsageExportFormat::Json => {
                let mut value = serde_json::to_value(&report).map_err(|_| Error::Invalid)?;
                if !unpriced.is_empty() {
                    value["unpriced"] =
                        serde_json::to_value(&unpriced).map_err(|_| Error::Invalid)?;
                }
                ("json", "application/json", json(&value)?)
            }
            UsageExportFormat::Csv => {
                let mut text = String::from(
                    "backend_model,input_tokens,output_tokens,active_generation_ms,avg_tok_per_sec,source,billing,usd\r\n",
                );
                for (r, charge) in report.attribution.iter().zip(charges) {
                    let (billing, usd) = match r.billing {
                        BillingMode::SubscriptionIncluded { .. } => ("included", 0.),
                        BillingMode::ApiMeteredUsd { usd } => (
                            if charge == Charge::Local {
                                "local"
                            } else {
                                "api_metered_usd"
                            },
                            usd,
                        ),
                    };
                    text.push_str(&format!(
                        "\"{}\",{},{},{},{},{},{billing},{usd}\r\n",
                        r.row_key.replace('"', "\"\""),
                        r.input_tokens,
                        r.output_tokens,
                        r.active_generation_ms,
                        r.avg_tok_per_sec,
                        match r.source {
                            MeasurementSource::Exact => "exact",
                            MeasurementSource::ObservedLocal => "observed_local",
                            MeasurementSource::Estimated => "estimated",
                        }
                    ));
                }
                for r in &unpriced {
                    let source = match r.source {
                        MeasurementSource::Exact => "exact",
                        MeasurementSource::ObservedLocal => "observed_local",
                        MeasurementSource::Estimated => "estimated",
                    };
                    text.push_str(&format!(
                        "\"{}\",{},{},{},{},{},unknown_pricing,\r\n",
                        r.row_key.replace('"', "\"\""),
                        r.input_tokens,
                        r.output_tokens,
                        r.active_generation_ms,
                        r.avg_tok_per_sec,
                        source
                    ));
                }
                ("csv", "text/csv", text)
            }
        };
        Ok(UsageExportPayload {
            window,
            format,
            filename: format!("usage.{ext}"),
            mime_type: mime.into(),
            content,
            row_count: (report.attribution.len() + unpriced.len()) as u32,
        })
    }
}

impl Sample {
    fn generated(&self) -> SafeU64 {
        if self.active == SafeU64::ZERO {
            SafeU64::ZERO
        } else {
            self.speed_output.unwrap_or(self.output)
        }
    }
    pub(super) fn reservation(db: &Connection, request: &str, attempt: &str) -> Result<Self> {
        decode(db.query_row(
            "SELECT origin FROM live_grants WHERE request=? AND attempt=?",
            [request, attempt],
            |r| r.get(0),
        )?)
    }
}
// Copy the immutable attribution after the main switch commits and before
// starting its successor. This channel cannot send, wake, or complete a turn.
pub(super) fn retire(store: &Store, ledger: &Telemetry, attempt: Option<String>) -> Result<()> {
    // The durable fence itself is the outbox. Replay on boot repairs a
    // crash between databases, including every dispatched retry of a turn.
    let rows=store.db.call(move|db|{
        let mut stmt=db.prepare("SELECT request,attempt,origin FROM live_grants WHERE phase='fenced' AND (?1 IS NULL OR attempt=?1)")?;
        Ok(stmt.query_map([attempt],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?)))?.collect::<rusqlite::Result<Vec<_>>>()?)
    })?;
    if rows.is_empty() {
        return Ok(());
    }
    let store = store.clone();
    ledger.actor().call(move|db| {
        drain(&store,db)?;
        let tx=db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS retired_requests(request TEXT PRIMARY KEY,attempt TEXT NOT NULL,origin TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS wire_usage(attempt TEXT PRIMARY KEY,ts INTEGER NOT NULL,body TEXT NOT NULL);
            CREATE INDEX IF NOT EXISTS wire_time ON wire_usage(ts);")?;
        for (request,attempt,origin) in rows {
            tx.execute("INSERT INTO retired_requests VALUES(?,?,?) ON CONFLICT(request) DO NOTHING",rusqlite::params![request,attempt,origin])?;
        }
        tx.commit()?;
        Ok(())
    })
}
impl Telemetry {
    /// Exact cumulative reconciliation from an authorized collector. The caller
    /// supplies no routing metadata. No rates or UI events are generated here.
    pub fn reconcile_fenced(
        &self,
        gate: &crate::auth::AuthGate,
        session: &Session,
        permit: crate::platform::Permit,
        request: uuid::Uuid,
        sample_id: u64,
        counts: hex_core::TokenCounts,
    ) -> Result<bool> {
        use rusqlite::OptionalExtension;
        gate.consume(session, request, Op::Write, permit)?;
        let seq = i64::try_from(sample_id).map_err(|_| Error::Invalid)?;
        valid(
            seq > 0
                && counts.input.is_some()
                && counts.output.is_some()
                && (!counts.cache_read_included_in_input
                    || counts.cache_read.unwrap_or(0) <= counts.input.unwrap_or(0)),
        )?;
        self.actor().write(move |db| {
            let (attempt, body): (String, String) = db.query_row(
                "SELECT attempt,origin FROM retired_requests WHERE request=?",
                [request.to_string()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            let attempt_id = uuid::Uuid::parse_str(&attempt).map_err(|_| Error::Invalid)?;
            let key = format!("{attempt}/{request}/0");
            let latest = db
                .query_row(
                    "SELECT body FROM wire_usage WHERE attempt=?",
                    [&key],
                    |row| row.get(0),
                )
                .optional()?;
            let mut sample: Sample = decode(latest.unwrap_or(body))?;
            if sample.point.as_ref().is_some_and(|p| p.seq >= seq) {
                return Ok(false);
            }
            let mut counts = counts;
            if let Some(old) = &sample.point {
                counts.cache_read = counts.cache_read.or(old.cache_read.map(|n| n.get()));
                counts.cache_write = counts.cache_write.or(old.cache_write.map(|n| n.get()));
                counts.cache_read_included_in_input |= old.inclusive;
            }
            valid(
                !counts.cache_read_included_in_input
                    || counts.cache_read.unwrap_or(0) <= counts.input.unwrap_or(0),
            )?;
            let normalized = counts.normalize();
            let input = safe(
                normalized
                    .uncached_input
                    .unwrap_or(0)
                    .saturating_add(normalized.cache_read.unwrap_or(0))
                    .saturating_add(normalized.cache_write.unwrap_or(0)),
            )?;
            let output = safe(normalized.output_total.ok_or(Error::Invalid)?)?;
            let point = Point {
                attempt_id,
                request_id: request,
                draft: false,
                seq,
                input_delta: input.get() as i64 - sample.input.get() as i64,
                output_delta: output.get() as i64 - sample.output.get() as i64,
                inclusive: counts.cache_read_included_in_input,
                late: true,
                cache_read: counts.cache_read.map(safe).transpose()?,
                cache_write: counts.cache_write.map(safe).transpose()?,
                source: MeasurementSource::Exact,
            };
            sample.speed_output = Some(sample.generated());
            sample.input = input;
            sample.output = output;
            sample.attempt = point.key();
            sample.point = Some(point);
            write_sample(db, &sample)
        })
    }
}

fn write_sample(tx: &Connection, sample: &Sample) -> Result<bool> {
    let key = if let Some(p) = &sample.point {
        let domain = if p.draft { 2 } else { 0 };
        let inserted=tx.execute(
                "INSERT INTO usage_records VALUES(?,?,?,?,?,?,?,?)
                 ON CONFLICT(attempt_id,request_id,accounting_domain,event_seq_or_sample_id) DO NOTHING",
                rusqlite::params![uuid::Uuid::now_v7(),p.attempt_id,p.request_id,domain,p.seq,p.input_delta,p.output_delta,p.source as i32],
            )?;
        if inserted == 0 {
            return Ok(false);
        }
        format!("{}/{}/{}", p.attempt_id, p.request_id, domain)
    } else {
        sample.attempt.clone()
    };
    // A late event may enter through either the reducer or the collector.
    // Keep the original timing and numerator, even for a new billing revision.
    let mut projection;
    let snapshot = if sample.point.as_ref().is_some_and(|p| p.late) {
        use rusqlite::OptionalExtension;
        let previous = tx
            .query_row("SELECT body FROM wire_usage WHERE attempt=?", [&key], |r| {
                r.get::<_, String>(0)
            })
            .optional()?
            .map(decode::<Sample>)
            .transpose()?;
        projection = sample.clone();
        projection.speed_output = Some(previous.as_ref().map_or(SafeU64::ZERO, Sample::generated));
        if let Some(prior) = previous {
            projection.active = prior.active;
            projection.ttft = prior.ttft;
        }
        &projection
    } else {
        sample
    };
    tx.execute("INSERT INTO wire_usage VALUES(?,?,?) ON CONFLICT(attempt) DO UPDATE SET ts=excluded.ts,body=excluded.body WHERE json_extract(excluded.body,'$.point.seq')>json_extract(wire_usage.body,'$.point.seq')",
            rusqlite::params![key, snapshot.at.get() as i64, json(snapshot)?])?;
    Ok(true)
}

#[cfg(test)]
mod telemetry_tests {
    use super::*;

    #[test]
    fn paired_ttft_and_active_rate_ownership() -> Result<()> {
        let mut sum = Sum::default();
        for ms in [0, 200, 100, 0] {
            sum.add(
                &Sample {
                    attempt: "a".into(),
                    point: None,
                    session: SessionId::new("s"),
                    workspace: None,
                    bot: BotId::new("b"),
                    group: None,
                    backend: BackendId::new("engine"),
                    model: "model".into(),
                    at: SafeU64::ZERO,
                    input: safe(1000)?,
                    output: safe(8)?,
                    speed_output: Some(safe(8)?),
                    active: safe(1000)?,
                    ttft: safe(ms)?,
                },
                0,
            )?;
        }
        assert_eq!(sum.average_ttft(), 150);
        assert_eq!(sum.speed(), 8.0);
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE wire_records(kind TEXT);
            CREATE TABLE wire_usage(attempt TEXT PRIMARY KEY, body TEXT);
            INSERT INTO wire_usage VALUES('a/r/0','{\"ttft\":0,\"active\":0,\"point\":{\"late\":false}}')")?;
        fill_visible_timing(&db, "a/r/0", safe(100)?, safe(500)?)?;
        fill_visible_timing(&db, "a/r/0", safe(200)?, safe(600)?)?;
        let times: (i64, i64) = db.query_row(
            "SELECT json_extract(body,'$.ttft'),json_extract(body,'$.active') FROM wire_usage",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        assert_eq!(times, (100, 500));
        init(&db)?;
        let mut sample = tick(&db)?;
        sample.live_tok_per_sec = 4.0;
        publish(&db, &TurnId::new("a"), sample.clone())?;
        sample.measurement_source = MeasurementSource::Exact;
        publish(&db, &TurnId::new("b"), sample)?;
        assert_eq!(tick(&db)?.measurement_source, MeasurementSource::Estimated);
        stop(&db, &TurnId::new("a"))?;
        assert_eq!(tick(&db)?.measurement_source, MeasurementSource::Exact);
        stop(&db, &TurnId::new("b"))?;
        assert_eq!(tick(&db)?.live_tok_per_sec, 0.0);
        Ok(())
    }
}
