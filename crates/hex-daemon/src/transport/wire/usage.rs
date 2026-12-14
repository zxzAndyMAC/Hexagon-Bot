//! Conversation commit and usage intent are atomic. Copy intents to the
//! independent ledger before acknowledging them. Replays dedupe by attempt.
use super::*;
use crate::telemetry_store::Telemetry;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Serialize, Deserialize)]
pub(super) struct Sample {
    pub attempt: String,
    pub session: SessionId,
    pub workspace: Option<WorkspaceScopeId>,
    pub bot: BotId,
    pub group: Option<GroupId>,
    pub backend: BackendId,
    pub model: String,
    pub at: SafeU64,
    pub input: SafeU64,
    pub output: SafeU64,
    pub active: SafeU64,
    pub ttft: SafeU64,
}
record!(Sample, String, attempt);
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
    for row in stmt.query_map([], |r| r.get(0))? {
        current = decode(row?)?;
        rate += current.live_tok_per_sec;
    }
    current.live_tok_per_sec = rate;
    Ok(current)
}
pub(super) fn notify(store: &Store, ledger: &Telemetry) {
    let store = store.clone();
    ledger.0.try_post(move |db| {
        // Contention or shutdown leaves the outbox for the next wake/report.
        let _ = drain(&store, db);
    });
}
fn drain(store: &Store, db: &mut Connection) -> Result<()> {
    let pending = store.db.call(|db| Sample::all(db))?;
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
    for sample in pending {
        tx.execute(
            "INSERT INTO wire_usage VALUES(?,?,?) ON CONFLICT(attempt) DO NOTHING",
            rusqlite::params![sample.attempt, sample.at.get() as i64, json(&sample)?],
        )?;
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
    input: u64,
    output: u64,
    active: u64,
    ttft: u64,
    n: u64,
}
impl Sum {
    fn add(&mut self, r: &Sample) -> Result<()> {
        let add = |a: u64, v: SafeU64| {
            safe(a)?
                .checked_add(v.get())
                .map(|n| n.get())
                .ok_or(Error::Rpc(ErrorCode::SafeIntegerOverflow))
        };
        self.input = add(self.input, r.input)?;
        self.output = add(self.output, r.output)?;
        self.active = add(self.active, r.active)?;
        self.ttft = add(self.ttft, r.ttft)?;
        self.n += 1;
        Ok(())
    }
    fn speed(&self) -> f64 {
        if self.active == 0 {
            0.
        } else {
            self.output as f64 * 1000. / self.active as f64
        }
    }
}
fn key(s: &Sample, d: UsageAttributionDimension) -> String {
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
impl Kernel {
    pub(super) fn usage(
        &self,
        window: UsageWindow,
        dimension: UsageAttributionDimension,
    ) -> Result<UsageReport> {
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
        self.telemetry.0.call(move |db| {
            drain(&store, db)?;
            let mut all = Sum::default();
            let mut time = BTreeMap::<u64, Sum>::new();
            let mut rows = BTreeMap::<String, (Sample, Sum)>::new();
            if db.table_exists(None, "wire_usage")? {
                let mut stmt = db.prepare(
                    "SELECT body FROM wire_usage WHERE ts BETWEEN ? AND ? ORDER BY ts,rowid",
                )?;
                for row in
                    stmt.query_map([from as i64, generated_at_ms.get() as i64], |r| r.get(0))?
                {
                    let sample: Sample = decode(row?)?;
                    all.add(&sample)?;
                    time.entry(sample.at.get() / bucket * bucket)
                        .or_default()
                        .add(&sample)?;
                    let key = key(&sample, dimension);
                    if let Some((_, sum)) = rows.get_mut(&key) {
                        sum.add(&sample)?;
                    } else {
                        let mut sum = Sum::default();
                        sum.add(&sample)?;
                        rows.insert(key, (sample, sum));
                    }
                }
            }
            let mut series = vec![];
            let mut spark = vec![];
            for (start, sum) in time {
                spark.push(sum.speed());
                series.push(UsageSeriesPoint {
                    bucket_start_ms: safe(start)?,
                    input_tokens: safe(sum.input)?,
                    output_tokens: safe(sum.output)?,
                    cache_read_tokens: SafeU64::ZERO,
                    estimated_cost_usd: 0.,
                });
            }
            let mut attribution = vec![];
            for (row_key, (r, sum)) in rows {
                let by_session = dimension == UsageAttributionDimension::SessionWorkspace;
                let by_backend = dimension == UsageAttributionDimension::BackendModel;
                attribution.push(UsageAttributionRow {
                    dimension,
                    label: row_key.clone(),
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
                    cache_read_tokens: SafeU64::ZERO,
                    cache_hit_ratio: 0.,
                    avg_tok_per_sec: sum.speed(),
                    active_generation_ms: safe(sum.active)?,
                    billing: BillingMode::SubscriptionIncluded {
                        estimated_usd: Some(0.),
                    },
                    source: MeasurementSource::Estimated,
                });
            }
            let kpi = UsageKpiSummary {
                live_tok_per_sec: store.db.call(|db| tick(db))?.live_tok_per_sec,
                live_tok_per_sec_sparkline: spark,
                total_input_tokens: safe(all.input)?,
                total_output_tokens: safe(all.output)?,
                total_active_generation_ms: safe(all.active)?,
                total_cache_read_tokens: SafeU64::ZERO,
                total_cache_write_tokens: SafeU64::ZERO,
                estimated_cost_usd: 0.,
                cost_source: MeasurementSource::Estimated,
                primary_quota: None,
                cache_hit_ratio: 0.,
                avg_ttft_ms: safe(all.ttft.checked_div(all.n).unwrap_or(0))?,
            };
            Ok(UsageReport {
                window,
                generated_at_ms,
                kpi,
                series,
                attribution,
            })
        })
    }
    pub(super) fn export_usage(
        &self,
        window: UsageWindow,
        format: UsageExportFormat,
    ) -> Result<UsageExportPayload> {
        let report = self.usage(window, UsageAttributionDimension::BackendModel)?;
        let (ext, mime, content) = match format {
            UsageExportFormat::Json => ("json", "application/json", json(&report)?),
            UsageExportFormat::Csv => {
                let mut text = String::from(
                    "backend_model,input_tokens,output_tokens,active_generation_ms,avg_tok_per_sec,source\r\n",
                );
                for r in &report.attribution {
                    text.push_str(&format!(
                        "\"{}\",{},{},{},{},estimated\r\n",
                        r.row_key.replace('"', "\"\""),
                        r.input_tokens,
                        r.output_tokens,
                        r.active_generation_ms,
                        r.avg_tok_per_sec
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
            row_count: report.attribution.len() as u32,
        })
    }
}
