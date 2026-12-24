use super::*;
use crate::platform::{LocalStore, SecretStore, Vault};
use crate::transport::HostServices;
use std::sync::Arc;

use std::sync::atomic::{AtomicBool, Ordering};
struct NoSecrets(Arc<AtomicBool>);
impl SecretStore for NoSecrets {
    fn read(&self, _: Uuid) -> Result<zeroize::Zeroizing<Vec<u8>>> {
        self.0.store(true, Ordering::SeqCst);
        Err(Error::Denied)
    }
    fn put(&self, _: Uuid, _: &[u8]) -> Result<()> {
        self.0.store(true, Ordering::SeqCst);
        Err(Error::Denied)
    }
    fn remove(&self, _: Uuid) -> Result<()> {
        self.0.store(true, Ordering::SeqCst);
        Err(Error::Denied)
    }
}

fn fixture(
    store: &Store,
    id: DraftId,
    checked: SafeU64,
    until: SafeU64,
    secrets: NoSecrets,
) -> Result<Providers> {
    let backend = BackendId::new(fresh());
    let key = Uuid::now_v7();
    let v = ServiceView {
        id: fresh().into(),
        rev: 1.into(),
        preset_id: None,
        brand_key: None,
        name: "Lab".into(),
        protocol: ModelServiceProtocol::OpenAiChat,
        endpoint_display: "https://example.invalid/v1/chat/completions".into(),
        enabled: true,
        key_state: ServiceKeyState::Stored {
            fingerprint_redacted: "fixture".into(),
        },
        test_state: ServiceTestState::Verified {
            checked_at_ms: checked,
            latency_ms: 1.into(),
            model_id: "sample".into(),
            verified_until_ms: until,
        },
        model_count: 1,
        is_background_utility: false,
        is_image_generation: false,
    };
    let price = hex_telemetry::ModelPriceEntry {
        provider_id: "lab".into(),
        model_id: "sample".into(),
        currency: hex_telemetry::CurrencyCode::usd(),
        effective_from: core::TimestampMs::new(0),
        input_micro_usd_per_1m: 0,
        output_micro_usd_per_1m: 1_000_000,
        cache_read_micro_usd_per_1m: 0,
        cache_write_micro_usd_per_1m: 0,
    };
    let evidence = HostServices::default()
        .with_service_price(&v, Some(key), price, until.get() + 60_000, None)?
        .evidence;
    store.db.write(move |db| {
        db.execute(
            "INSERT INTO services(id,body,key_ref) VALUES(?,?,?)",
            params![v.id.as_str(), json(&v)?, key.to_string()],
        )?;
        let mut m = selection::descriptor("sample".into());
        m.context_window = Some(4096);
        m.max_output_tokens = Some(2048);
        db.execute(
            "INSERT INTO service_models(service,model,body) VALUES(?,?,?)",
            params![v.id.as_str(), "sample", json(&m)?],
        )?;
        db.execute(
            "INSERT INTO route_bindings(service,model,backend) VALUES(?,?,?)",
            params![v.id.as_str(), "sample", backend.as_str()],
        )?;
        let binding = receipts::digest(&(
            &v.id,
            v.rev,
            &v.endpoint_display,
            v.protocol,
            &v.key_state,
            Some(key),
            &v.test_state,
        ))?;
        let proof = serde_json::json!({"service":v.id,"binding":binding});
        db.execute(
            "INSERT INTO wire_records VALUES('Verification',?,?)",
            params![v.id.as_str(), json(&proof)?],
        )?;
        let row: compose::Draft = serde_json::from_value(
            serde_json::json!({"draft_id":id,"kind":ComposeDraftKind::Bot,"status":"Generating"}),
        )
        .map_err(|_| Error::Invalid)?;
        row.save(db)?;
        db.execute(
            "INSERT INTO background_utility_route VALUES(1,?)",
            [backend.as_str()],
        )?;
        Ok(())
    })?;
    let vault: LocalStore = Box::new(secrets);
    let providers = Providers::stored([7; 32], store, Arc::new(Vault::new(vault)), evidence)?;
    providers.install(store)?;
    Ok(providers)
}

#[test]
fn exact_charge_survives_only_expiry_in_the_writer_queue() -> Result<()> {
    let home = tempfile::tempdir()?;
    let store = Store::open(home.path())?;
    let id = DraftId::new(fresh());
    let checked = now()?;
    let until = safe(checked.get() + 1500)?;
    let accessed = Arc::new(AtomicBool::new(false));
    let providers = fixture(
        &store,
        id.clone(),
        checked,
        until,
        NoSecrets(accessed.clone()),
    )?;
    let route = providers.all().pop().ok_or(Error::Invalid)?;
    let rt = Runtime {
        store: store.clone(),
        ledger: crate::telemetry_store::Telemetry::open(home.path())?,
        changes: Default::default(),
        providers: providers.clone(),
        spool: None,
    };
    let slot = FallbackSlot {
        backend_id: route.id.clone(),
        model_id: route.model.clone(),
        effort: None,
        permission_profile: None,
        health: FallbackSlotHealth::Ready,
    };
    let mut host = background_host(
        rt,
        id,
        slot,
        Uuid::now_v7(),
        TurnCancel::default(),
        "test".into(),
    )?;
    host.lane.step(Input::Start);
    let grant = host.grant()?;
    let lane = host.lane.clone();
    let (cost, price) = route.charge(&providers, false, 2048, 2048)?;
    store.db.write(move |db| {
        grant.reserve(db, &lane)?;
        grant.advance(db, &lane, "reserved", "claimed")?;
        spend::reserve(db, &grant.request, cost)?;
        grant.advance(db, &lane, "claimed", "dispatched")
    })?;
    let state = &host.lane.state;
    let actual = spend::actual(
        price.as_ref(),
        &core::UsageRecord {
            record_id: core::UsageRecordId::from_uuid(uid()),
            session_id: state.session_id(),
            turn_id: state.turn_id(),
            attempt_id: parse(&host.lane.attempt)?,
            attempt_epoch: state.epoch(),
            request_id: host.request_id,
            bot_id: state.bot_id(),
            backend_id: parse(route.id.as_str())?,
            model_id: route.model.clone(),
            accounting_domain: "api".into(),
            attributed_account: None,
            workspace_scope_id: None,
            host_id: core::ExecutionHostId::local_host(),
            measurement_source: core::MeasurementSource::Exact,
            billing_mode: core::BillingMode::ApiMetered {
                currency: "USD".into(),
                micro_usd: None,
            },
            counts: core::TokenCounts {
                input: Some(8),
                output: Some(4),
                ..Default::default()
            },
            incomplete: false,
            identity_confidence: core::IdentityConfidence::Stable,
            last_adjustment_output: 0,
            observed_at: core::TimestampMs::new(checked.get()),
        },
    );
    assert_eq!(actual, Some(4));
    let settle = |terminal: Grant, change: &'static str| {
        let lane = host.lane.clone();
        store.db.write(move |db| {
            if !change.is_empty() {
                assert_eq!(db.execute(change, [])?, 1);
            }
            spend::settle(db, &terminal.request, actual)?;
            terminal.advance(db, &lane, "dispatched", "completed")
        })
    };
    let terminal = host.grant()?;
    assert!(now()? < until);
    store.db.try_post(move |_| {
        let left = until.get().saturating_sub(now().map_or(0, |v| v.get()));
        std::thread::sleep(std::time::Duration::from_millis(left.min(2000) + 1));
    });
    for change in [
        "UPDATE services SET body=json_set(body,'$.rev',2)",
        "UPDATE services SET body=json_set(body,'$.enabled',json('false'))",
        "UPDATE services SET body=json_set(body,'$.endpoint_display','https://other.invalid')",
        "UPDATE services SET key_ref='00000000-0000-4000-8000-000000000001'",
        "DELETE FROM wire_records WHERE kind='Verification'",
        "DELETE FROM background_utility_route",
    ] {
        assert!(
            matches!(
                settle(terminal.clone(), change),
                Err(Error::Stale | Error::Denied)
            ),
            "{change}"
        );
    }
    assert!(now()? >= until);
    // D81 INV-D81-03: persisted ModelService Verified does not self-destruct at verified_until_ms;
    // all 6 service tamper mutations above still fail closed while terminal settlement commits
    // without touching the vault.
    assert!(providers.valid_now(&route.id).is_ok());
    store
        .db
        .call(move |db| providers.commit(db.transaction()?))?;
    let committed = settle(terminal.clone(), "");
    let row: (i64, Option<i64>) = store.db.call(|db| {
        Ok(
            db.query_row("SELECT reserved,actual FROM turn_spend", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?,
        )
    })?;
    assert!(!accessed.load(Ordering::SeqCst));
    assert_eq!(row, (2048, Some(4)), "terminal settlement {committed:?}");
    committed?;
    assert!(settle(terminal, "").is_err());

    // Option A: Binding::Loopback still enforces verified_until_ms TTL; verify an admitted
    // grant survives TTL expiry in the writer queue while a fresh dispatch rejects expiry.
    let lb_id = DraftId::new(fresh());
    let lb_until = safe(now()?.get() + 250)?;
    let lb_backend = Uuid::now_v7();
    let lb_mock = serde_json::json!([{
        "id": lb_backend,
        "model": "sample",
        "api": "chat",
        "address": "127.0.0.1:1",
        "verified_until_ms": lb_until.get(),
        "output_micro_usd_per_1m": 1_000_000,
        "composer": true
    }]);
    store.db.write({
        let lb_id = lb_id.clone();
        move |db| {
            let row: compose::Draft = serde_json::from_value(serde_json::json!({
                "draft_id": lb_id,
                "kind": ComposeDraftKind::Bot,
                "status": "Generating"
            }))
            .map_err(|_| Error::Invalid)?;
            row.save(db)
        }
    })?;
    let lb_providers = Providers::load([8; 32], Some(lb_mock.to_string().as_bytes()))?;
    lb_providers.install(&store)?;
    let lb_route = lb_providers.all().pop().ok_or(Error::Invalid)?;
    let lb_rt = Runtime {
        store: store.clone(),
        ledger: crate::telemetry_store::Telemetry::open(home.path())?,
        changes: Default::default(),
        providers: lb_providers.clone(),
        spool: None,
    };
    let lb_slot = FallbackSlot {
        backend_id: lb_route.id.clone(),
        model_id: lb_route.model.clone(),
        effort: None,
        permission_profile: None,
        health: FallbackSlotHealth::Ready,
    };
    let mut lb_host = background_host(
        lb_rt,
        lb_id,
        lb_slot,
        Uuid::now_v7(),
        TurnCancel::default(),
        "test-loopback-ttl".into(),
    )?;
    lb_host.lane.step(Input::Start);
    let lb_grant = lb_host.grant()?;
    let lb_lane = lb_host.lane.clone();
    let (lb_cost, _) = lb_route.charge(&lb_providers, false, 2048, 2048)?;
    store.db.write({
        let lb_grant = lb_grant.clone();
        let lb_lane = lb_lane.clone();
        move |db| {
            lb_grant.reserve(db, &lb_lane)?;
            lb_grant.advance(db, &lb_lane, "reserved", "claimed")?;
            spend::reserve(db, &lb_grant.request, lb_cost)?;
            lb_grant.advance(db, &lb_lane, "claimed", "dispatched")
        }
    })?;
    while now()? < lb_until {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(lb_providers.valid_now(&lb_route.id).is_err());
    let lb_terminal = lb_host.grant()?;
    let lb_settle = store.db.write(move |db| {
        spend::settle(db, &lb_terminal.request, actual)?;
        lb_terminal.advance(db, &lb_lane, "dispatched", "completed")
    });
    lb_settle?;
    Ok(())
}
