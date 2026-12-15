use super::*;

pub(super) fn quota(
    p: &mut Peer,
    backend_id: Option<BackendId>,
) -> Test<(Vec<QuotaWindow>, SafeU64)> {
    let R::QuotaWindows {
        backend_id: scope,
        windows,
        observed_at_ms,
    } = p.query(Q::GetQuotaWindows {
        backend_id: backend_id.clone(),
    })?
    else {
        return Err("quota".into());
    };
    assert_eq!(scope, backend_id);
    Ok((windows, observed_at_ms))
}

pub(crate) fn next(stream: &mut Peer, seq: u64) -> Test<(Vec<QuotaWindow>, SafeU64)> {
    let StreamPayload::QuotaWindowsChanged {
        backend_id: None,
        windows,
        observed_at_ms,
    } = stream.event("budget", seq)?
    else {
        return Err("global window".into());
    };
    Ok((windows, observed_at_ms))
}

pub(super) fn observe_provider(h: &TempDir, provider: &serde_json::Value) -> Test<BackendId> {
    use hex_daemon::auth::{AppKey, AuthGate, Op};
    use hex_daemon::telemetry_store::Telemetry;
    use hex_telemetry::quota::Source;
    let pool = uuid::Uuid::parse_str(provider["id"].as_str().ok_or("pool")?)?;
    let gate = AuthGate::new([5; 32]);
    let challenge = gate.challenge()?;
    let proof = AppKey::new([5; 32]).prove(challenge.bytes());
    let session = gate.accept(challenge, &proof)?;
    let t = Telemetry::open(&h.path().join(".hexagon/v2/run"))?;
    for key in ["five_hour", "seven_day"] {
        let permit = gate.issue(&session, pool, Op::Write, Duration::from_secs(2))?;
        let sample = serde_json::json!({"rate_limits":{(key):{"used_percentage":25}}});
        assert!(t.observe_subscription(
            &gate,
            &session,
            permit,
            pool,
            Source::StatusLine,
            &sample
        )?);
    }
    Ok(BackendId::new(pool.to_string()))
}
