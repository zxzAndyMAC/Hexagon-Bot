//! This read-only global projection includes non-session charges. It never supplies
//! provider quota or participates in dispatch.
use super::*;

const DAY_MS: u64 = 86_400_000;

pub(in crate::transport::wire) fn spend_warning(db: &Connection) -> Result<Option<QuotaWindow>> {
    warning_at(db, now()?.get())
}

fn warning_at(db: &Connection, at_ms: u64) -> Result<Option<QuotaWindow>> {
    let guard = settings::load(db)?.spend_guardrails;
    let Some(warn) = guard.daily_warn_micro_usd else {
        return Ok(None);
    };
    let start = at_ms / DAY_MS * DAY_MS;
    let end = safe(start + DAY_MS)?;
    let mut query = db.prepare(
        "SELECT at, actual IS NOT NULL, coalesce(actual,reserved) FROM turn_spend
         WHERE source='api' AND at>=? AND at<? AND coalesce(actual,reserved)>0",
    )?;
    let mut rows = query.query([start as i64, end.get() as i64])?;
    let (mut settled, mut total) = (0u128, 0u128);
    let (mut last_settled, mut last_charge) = (0u64, 0u64);
    while let Some(row) = rows.next()? {
        let at = u64::try_from(row.get::<_, i64>(0)?).map_err(|_| Error::Invalid)?;
        let amount = u128::try_from(row.get::<_, i64>(2)?).map_err(|_| Error::Invalid)?;
        if row.get::<_, bool>(1)? {
            settled += amount;
            last_settled = last_settled.max(at);
        }
        total += amount;
        last_charge = last_charge.max(at);
    }
    // Unknown amounts and released reservations cannot raise or refresh a warning.
    let threshold = u128::from(warn.get());
    let (window_id, observed) = if settled > 0 && settled >= threshold {
        ("utc_day_settled", last_settled)
    } else if total > 0 && total >= threshold {
        ("utc_day_reserved", last_charge)
    } else {
        return Ok(None);
    };
    Ok(Some(QuotaWindow {
        backend_id: None,
        pool_ref: "local_spend_guard".into(),
        source: "local_turn_spend".into(),
        metric: "daily_spend_guardrail".into(),
        window_id: window_id.into(),
        trust_tier: QuotaTrustTier::LocalLedger,
        enforcement: QuotaEnforcement::SoftWarn,
        observed_at_ms: safe(observed)?,
        duration_s: Some(safe(DAY_MS / 1000)?),
        reset_at_ms: Some(end),
        valid_until_ms: Some(end),
        remaining_bps: None,
        burn_rate_eta_s: None,
    }))
}

#[test]
fn utc_midnight_expires_only_the_prior_day_and_uses_recorded_times() -> Result<()> {
    let db = Connection::open_in_memory()?;
    catalog::init(&db)?;
    settings::init(&db)?;
    turns::prepare(&db)?;
    let mut config = settings::load(&db)?;
    config.spend_guardrails.daily_warn_micro_usd = Some(10.into());
    settings::save(&db, &config)?;
    db.execute(
        "INSERT INTO turn_spend VALUES
         ('old',?1-1,'api',NULL,10),('new',?1,'api',10,NULL)",
        [DAY_MS as i64],
    )?;
    let previous = warning_at(&db, DAY_MS - 1)?.ok_or(Error::Invalid)?;
    assert_eq!(previous.window_id, "utc_day_settled");
    assert_eq!(previous.observed_at_ms.get(), DAY_MS - 1);
    assert_eq!(previous.reset_at_ms, Some(safe(DAY_MS)?));
    let current = warning_at(&db, DAY_MS + 1)?.ok_or(Error::Invalid)?;
    assert_eq!(current.window_id, "utc_day_reserved");
    assert_eq!(current.observed_at_ms.get(), DAY_MS);
    assert_eq!(current.valid_until_ms, Some(safe(2 * DAY_MS)?));
    assert!(warning_at(&db, 2 * DAY_MS)?.is_none());
    Ok(())
}
