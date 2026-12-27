//! Each transport request owns one reservation. Missing final usage never frees it.
use super::*;
use hex_core::{
    CircuitBreakerVerdict as Verdict, ExecutionCircuitBreaker, SpendLedgerSnapshot, SpendLimitBand,
    SpendPolicy, ToolStepGuard,
};
use hex_telemetry::pricing::{ModelPriceEntry, PricedUsageOutcome, PricingCatalog};
use rusqlite::params;

pub(in crate::transport::wire) enum Cost {
    Local,
    Subscription,
    Metered(Option<u64>),
}

impl Cost {
    pub(in crate::transport::wire) fn tokens(
        price: Option<&ModelPriceEntry>,
        input: u32,
        output: u32,
    ) -> Self {
        Self::Metered(price.and_then(|p| {
            let rate = p
                .input_micro_usd_per_1m
                .max(p.cache_read_micro_usd_per_1m)
                .max(p.cache_write_micro_usd_per_1m);
            let scaled = u128::from(rate) * u128::from(input)
                + u128::from(p.output_micro_usd_per_1m) * u128::from(output);
            u64::try_from(scaled.div_ceil(1_000_000)).ok()
        }))
    }
}

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS turn_spend(
        request TEXT PRIMARY KEY, at INTEGER NOT NULL, source TEXT NOT NULL,
        reserved INTEGER CHECK(reserved>=0), actual INTEGER CHECK(actual>=0));
        CREATE INDEX IF NOT EXISTS spend_window ON turn_spend(at) WHERE source='api';",
    )?;
    Ok(())
}

fn policy(g: SpendGuardrails) -> Result<SpendPolicy> {
    let band = |warn: Option<SafeU64>, limit: Option<SafeU64>| {
        let cap = limit.map_or(u64::MAX, |n| n.get());
        SpendLimitBand::new(warn.map_or(cap, |n| n.get()), cap).map_err(|_| Error::Invalid)
    };
    Ok(SpendPolicy::new(
        (g.daily_warn_micro_usd.is_some() || g.daily_hard_cap_micro_usd.is_some())
            .then(|| band(g.daily_warn_micro_usd, g.daily_hard_cap_micro_usd))
            .transpose()?,
        g.monthly_hard_cap_micro_usd
            .map(|limit| band(None, Some(limit)))
            .transpose()?,
    ))
}

pub(in crate::transport::wire) fn evaluate(
    db: &Connection,
    at: i64,
    pending: Option<u64>,
) -> Result<bool> {
    let g = settings::load(db)?.spend_guardrails;
    let hard = g.daily_hard_cap_micro_usd.is_some() || g.monthly_hard_cap_micro_usd.is_some();
    if !hard && g.daily_warn_micro_usd.is_none() {
        return Ok(false);
    }
    let Some(pending) = pending else {
        return if hard {
            Err(Error::Rpc(ErrorCode::QuotaExhausted))
        } else {
            Ok(false)
        };
    };
    let mut snapshot = SpendLedgerSnapshot {
        pending_estimated_micro_usd: pending,
        ..Default::default()
    };
    let (day, month): (i64, i64) = db.query_row(
        "SELECT unixepoch(?1/1000,'unixepoch','start of day')*1000,
        unixepoch(?1/1000,'unixepoch','start of month')*1000",
        [at],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let mut q = db.prepare(
        "SELECT at,coalesce(actual,reserved) FROM turn_spend WHERE source='api' AND at>=?",
    )?;
    let mut rows = q.query([if g.monthly_hard_cap_micro_usd.is_some() {
        month
    } else {
        day
    }])?;
    while let Some(row) = rows.next()? {
        let amount = row
            .get::<_, Option<i64>>(1)?
            .map(|v| v as u64)
            .unwrap_or(if hard { u64::MAX } else { 0 });
        if row.get::<_, i64>(0)? >= day {
            snapshot.daily_spent_micro_usd = snapshot.daily_spent_micro_usd.saturating_add(amount);
        }
        snapshot.monthly_spent_micro_usd = snapshot.monthly_spent_micro_usd.saturating_add(amount);
    }
    match ExecutionCircuitBreaker::evaluate_turn_step(
        &policy(g)?,
        snapshot,
        &mut ToolStepGuard::default(),
        None,
    ) {
        Verdict::Allow => Ok(false),
        Verdict::SoftWarn(_) => Ok(true),
        Verdict::HaltNeedsYou(_) => Err(Error::Rpc(ErrorCode::QuotaExhausted)),
    }
}

pub(in crate::transport::wire) fn reserve(
    db: &Connection,
    request: &str,
    cost: Cost,
) -> Result<bool> {
    require(!db.is_autocommit())?;
    let at = now()?.get() as i64;
    let (source, upper, warning) = match cost {
        Cost::Local => ("local", None, false),
        Cost::Subscription => ("subscription", None, false),
        Cost::Metered(n) => ("api", n, evaluate(db, at, n)?),
    };
    db.execute(
        "INSERT INTO turn_spend VALUES(?,?,?,?,NULL)",
        params![
            request,
            at,
            source,
            upper
                .map(i64::try_from)
                .transpose()
                .map_err(|_| Error::Invalid)?
        ],
    )?;
    Ok(warning)
}

pub(in crate::transport::wire) fn settle(
    db: &Connection,
    request: &str,
    actual: Option<u64>,
) -> Result<()> {
    require(!db.is_autocommit())?;
    require(
        db.execute(
            "UPDATE turn_spend SET actual=? WHERE request=? AND actual IS NULL",
            params![
                actual
                    .map(i64::try_from)
                    .transpose()
                    .map_err(|_| Error::Invalid)?,
                request
            ],
        )? == 1,
    )
}

pub(super) fn actual(price: Option<&ModelPriceEntry>, record: &core::UsageRecord) -> Option<u64> {
    if record.incomplete || record.measurement_source != core::MeasurementSource::Exact {
        return None;
    }
    let mut catalog = PricingCatalog::new();
    if let Some(p) = price {
        catalog.insert(p.clone());
    }
    let provider = price.map_or("", |p| &p.provider_id);
    match catalog.price_record(provider, record) {
        PricedUsageOutcome::Priced {
            currency,
            micro_usd,
        } if currency.as_str() == "USD" => Some(micro_usd),
        _ => None,
    }
}

pub(super) fn notice(db: &Connection, a: &Active, message: &str) -> Result<()> {
    let mut s = SessionSummary::get(db, &a.session_id)?;
    sessions::append(
        db,
        &mut s,
        TimelineEntryKind::SystemNotice {
            code: Some(ErrorCode::QuotaExhausted),
            message: message.into(),
            severity: NoticeSeverity::Warning,
        },
    )?;
    Ok(())
}

pub(super) fn halt(db: &Connection, a: &Active, message: &str) -> Result<()> {
    if w3_bots::queue_halt(db, &a.session_id, &a.summary, message)? {
        notice(db, a, message)?;
    }
    Ok(())
}

impl Lane {
    pub(super) fn step_allowed(&mut self, db: &Connection) -> Result<bool> {
        if self.halted {
            return Ok(false);
        }
        let max = settings::load(db)?.spend_guardrails.max_tool_steps_per_turn;
        if self.steps.max_steps() != u32::from(max) {
            let mut changed = ToolStepGuard::new(u32::from(max)).map_err(|_| Error::Invalid)?;
            for _ in 0..self.steps.steps_executed() {
                changed.try_advance_step();
            }
            self.steps = changed;
        }
        let steps = &mut self.steps;
        let verdict = ExecutionCircuitBreaker::evaluate_turn_step(
            &SpendPolicy::unlimited(),
            Default::default(),
            steps,
            None,
        );
        match verdict {
            Verdict::HaltNeedsYou(_) => {
                self.halted = true;
                halt(
                    db,
                    &self.active,
                    "Tool step limit reached. Automatic execution stopped.",
                )?;
                Ok(false)
            }
            warning => {
                if matches!(warning, Verdict::SoftWarn(_))
                    && steps.steps_executed() == steps.warn_at_step()
                {
                    notice(db, &self.active, "Approaching the tool step limit.")?;
                }
                Ok(true)
            }
        }
    }
}
