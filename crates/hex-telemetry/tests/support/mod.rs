use hex_core::*;
pub fn request(name: &str) -> UsageDelta {
    let mut ids = DeterministicIdGen::new(1, 1);
    UsageDelta {
        record_id: UsageRecordId::generate(&mut ids),
        session_id: SessionId::generate(&mut ids),
        bot_id: BotId::generate(&mut ids),
        turn_id: TurnId::generate(&mut ids),
        attempt_id: AttemptId::generate(&mut ids),
        attempt_epoch: AttemptEpoch::initial(),
        request_id: RequestId::generate(&mut ids),
        backend_id: BackendId::generate(&mut ids),
        sample_id: Some(SampleId::new("1")),
        model_id: "fixture".into(),
        accounting_domain: name.into(),
        attributed_account: Some("a".into()),
        workspace_scope_id: None,
        host_id: ExecutionHostId::local_host(),
        origin: UsageEventOrigin::Live,
        measurement_source: MeasurementSource::Exact,
        basis: CounterBasis::Delta,
        scope: CounterScope::Request,
        billing_mode: BillingMode::UnknownPricing,
        counts: TokenCounts::default(),
        incomplete: false,
        observed_at: TimestampMs::ZERO,
    }
}
pub fn scope(name: &str) -> BillingScope {
    let (host, account) = name.split_once(':').unwrap_or(("local", name));
    BillingScope {
        host_id: if host == "local" {
            ExecutionHostId::local_host()
        } else {
            ExecutionHostId::remote(host)
        },
        account_key: account.into(),
        provider: "provider".into(),
        pool_id: PoolId::new("project:plan:models"),
    }
}
pub fn at(seconds: u64) -> LogicalTime {
    LogicalTime::new(seconds * 1000)
}
pub fn window(now: u64) -> RateLimitWindow {
    RateLimitWindow {
        window_id: "primary".into(),
        duration_secs: None,
        reset_at: None,
        observed_at: at(now),
        valid_until: at(now + 60),
        remaining_units: None,
        used_bps: None,
        enforcement: RateLimitEnforcement::SoftWarn,
    }
}
pub fn snap(scope: BillingScope, source: MeasurementSource, w: RateLimitWindow) -> QuotaSnapshot {
    QuotaSnapshot {
        scope,
        revision: Revision::new(w.observed_at.as_u64()),
        measurement_source: source,
        authoritative: source == MeasurementSource::Exact,
        observed_at: w.observed_at,
        windows: vec![w],
    }
}
