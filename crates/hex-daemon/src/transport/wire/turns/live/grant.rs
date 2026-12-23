//! Bind a single transport to its reservation. No URL, prompt or credential
//! participates in the persisted record. The grant binds the committed service revision.
use super::*;
use rusqlite::{OptionalExtension, params};

#[derive(Clone)]
pub(super) struct Grant {
    pub request: String,
    run: String,
    policy: Uuid,
    providers: Providers,
    accepted_at: SafeU64,
    accepted_route: Option<std::sync::Arc<providers::Route>>,
}
impl Host {
    pub(super) fn grant(&self) -> Result<Grant> {
        Ok(Grant {
            request: self.request_id.to_string(),
            run: self.run.to_string(),
            policy: self.rt.providers.policy_id()?,
            providers: self.rt.providers.clone(),
            accepted_route: self
                .rt
                .providers
                .route(&self.lane.active.summary.backend_id),
            accepted_at: now()?,
        })
    }
}
impl Grant {
    fn fingerprint(&self, db: &Connection, lane: &Lane, completing: bool) -> Result<String> {
        lane.check(db)?;
        let a = &lane.active;
        let t = &a.summary;
        // A catalog refresh may already have projected an expired proof away.
        // Only terminal TTL uses admission time. SQL and the live binding stamp stay current.
        let (binding, at) = if completing {
            (
                self.accepted_route.clone().ok_or(Error::Denied)?,
                self.accepted_at,
            )
        } else {
            (
                self.providers.route(&t.backend_id).ok_or(Error::Denied)?,
                now()?,
            )
        };
        require(binding.id == t.backend_id)?;
        lane.resources.check_at(&self.providers, &binding, at)?;
        let (scope, generation, prior) = if let Some(id) = &lane.draft {
            let row = compose::online::check(db, id)?;
            let generation = row
                .scope
                .as_ref()
                .map(|s| workspace::generation(db, s))
                .transpose()?;
            (row.scope, generation, None)
        } else {
            let session = SessionSummary::get(db, &a.session_id)?;
            let scope = session.workspace.scope_id().cloned();
            let generation = scope
                .as_ref()
                .map(|s| workspace::generation(db, s))
                .transpose()?;
            let prior: Option<(Uuid, Uuid, i64)> = db
                .query_row(
                    "SELECT id,native_session_id,synced_through_seq FROM backend_bindings
                 WHERE session_id=? AND bot_id=? AND backend_id=?",
                    params![
                        parse::<Uuid>(a.session_id.as_str())?,
                        parse::<Uuid>(t.bot_id.as_str())?,
                        parse::<Uuid>(t.backend_id.as_str())?
                    ],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            require(
                prior.is_none_or(|(_, _, seq)| seq >= 0 && seq as u64 <= session.last_seq.get()),
            )?;
            (scope, generation, prior)
        };
        if let Some(g) = &generation {
            admission::open(db, g)?;
        }
        let slot = lane.state.active_slot_index().ok_or(Error::Stale)?;
        let route = lane.state.chain().slot(slot).ok_or(Error::Stale)?;
        require(
            route.backend_id.to_string() == t.backend_id.as_str() && route.model_id == t.model_id,
        )?;
        binding.verify_service(
            db,
            &t.model_id,
            lane.draft.is_some() || lane.utility.is_some(),
            at,
        )?;
        let fingerprint = json(&(
            &self.request,
            &self.run,
            (self.policy, self.providers.binding_stamp(&t.backend_id)?),
            &a.session_id,
            &t.bot_id,
            &t.turn_id,
            &lane.attempt,
            t.attempt_epoch,
            slot,
            &t.backend_id,
            &t.model_id,
            (route.pool_id.as_str(), lane.effort(slot)),
            scope,
            generation,
            prior,
        ))?;
        Ok(core::sha256(fingerprint.as_bytes()).to_hex())
    }
    pub fn reserve(&self, db: &Connection, lane: &Lane) -> Result<()> {
        let a = &lane.active;
        let t = &a.summary;
        let (workspace, group) = if let Some(id) = &lane.draft {
            (compose::Draft::get(db, id)?.scope, None)
        } else {
            let s = SessionSummary::get(db, &a.session_id)?;
            (
                s.workspace.scope_id().cloned(),
                match s.target {
                    SessionTarget::GroupChat { group_id } => Some(group_id),
                    _ => None,
                },
            )
        };
        let origin = usage::Sample {
            attempt: String::new(),
            point: None,
            session: a.session_id.clone(),
            workspace,
            bot: t.bot_id.clone(),
            group,
            backend: t.backend_id.clone(),
            model: t.model_id.clone(),
            at: now()?,
            input: SafeU64::ZERO,
            output: SafeU64::ZERO,
            speed_output: Some(SafeU64::ZERO),
            active: SafeU64::ZERO,
            ttft: SafeU64::ZERO,
        };
        db.execute(
            "INSERT INTO live_grants(request,run,turn,attempt,draft,fingerprint,phase,origin)
            VALUES (?,?,?,?,?,?,'reserved',?)",
            params![
                self.request,
                self.run,
                a.turn_id.as_str(),
                lane.attempt,
                lane.draft.is_some() || lane.utility.is_some(),
                self.fingerprint(db, lane, false)?,
                json(&origin)?
            ],
        )?;
        Ok(())
    }
    pub fn advance(&self, db: &Connection, lane: &Lane, from: &str, to: &str) -> Result<()> {
        let completing = matches!(
            (from, to),
            ("dispatched", "completed") | ("dispatched", "draining") | ("draining", "completed")
        );
        let fingerprint = self.fingerprint(db, lane, completing)?;
        if to == "dispatched" {
            self.providers.valid_now(&lane.active.summary.backend_id)?;
        }
        require(
            db.execute(
                "UPDATE live_grants SET phase=? WHERE request=? AND run=? AND turn=?
            AND attempt=? AND draft=? AND fingerprint=? AND phase=?",
                params![
                    to,
                    self.request,
                    self.run,
                    lane.active.turn_id.as_str(),
                    lane.attempt,
                    lane.draft.is_some() || lane.utility.is_some(),
                    fingerprint,
                    from
                ],
            )? == 1,
        )
    }
}

#[cfg(test)]
#[path = "../providers/settlement.rs"]
mod settlement;

#[cfg(test)]
mod d74_grant_tests {
    use super::*;
    use crate::platform::{LocalStore, SecretStore, Vault};
    use crate::transport::HostServices;
    use std::sync::Arc;

    struct DeniedStore;
    impl SecretStore for DeniedStore {
        fn read(&self, _: Uuid) -> Result<zeroize::Zeroizing<Vec<u8>>> {
            Err(Error::Denied)
        }
        fn put(&self, _: Uuid, _: &[u8]) -> Result<()> {
            Err(Error::Denied)
        }
        fn remove(&self, _: Uuid) -> Result<()> {
            Err(Error::Denied)
        }
    }

    fn setup_expiring_service(
        store: &Store,
        id: DraftId,
        checked: SafeU64,
        until: SafeU64,
    ) -> Result<Providers> {
        let backend = BackendId::new(fresh());
        let key = Uuid::now_v7();
        let v = ServiceView {
            id: fresh().into(),
            rev: 1.into(),
            preset_id: None,
            brand_key: None,
            name: "D74Lab".into(),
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
            provider_id: "d74lab".into(),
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
        let vault: LocalStore = Box::new(DeniedStore);
        let providers = Providers::stored([74; 32], store, Arc::new(Vault::new(vault)), evidence)?;
        providers.install(store)?;
        Ok(providers)
    }

    #[test]
    fn d74_4b_draining_and_completed_survive_ttl_expiry_while_dispatch_still_enforces_ttl()
    -> Result<()> {
        let home = tempfile::tempdir()?;
        let store = Store::open(home.path())?;
        let id = DraftId::new(fresh());
        let checked = now()?;
        let until = safe(checked.get() + 400)?;
        let providers = setup_expiring_service(&store, id.clone(), checked, until)?;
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
            rt.clone(),
            id.clone(),
            slot.clone(),
            Uuid::now_v7(),
            TurnCancel::default(),
            "d74-draining".into(),
        )?;
        host.lane.step(Input::Start);
        let grant = host.grant()?;
        let lane = host.lane.clone();
        store.db.write({
            let grant = grant.clone();
            let lane = lane.clone();
            move |db| {
                grant.reserve(db, &lane)?;
                grant.advance(db, &lane, "reserved", "dispatched")
            }
        })?;

        // Reserve a second grant BEFORE expiry on a distinct draft/turn so we can verify
        // ("reserved", "dispatched") STILL enforces fresh TTL after expiry.
        let id_fresh = DraftId::new(fresh());
        store.db.write({
            let id_fresh = id_fresh.clone();
            move |db| {
                let row: compose::Draft = serde_json::from_value(serde_json::json!({
                    "draft_id": id_fresh,
                    "kind": ComposeDraftKind::Bot,
                    "status": "Generating"
                }))
                .map_err(|_| Error::Invalid)?;
                row.save(db)
            }
        })?;
        let mut host_fresh = background_host(
            rt,
            id_fresh,
            slot,
            Uuid::now_v7(),
            TurnCancel::default(),
            "d74-fresh".into(),
        )?;
        host_fresh.lane.step(Input::Start);
        let grant_fresh = host_fresh.grant()?;
        let lane_fresh = host_fresh.lane.clone();
        store.db.write({
            let grant_fresh = grant_fresh.clone();
            let lane_fresh = lane_fresh.clone();
            move |db| grant_fresh.reserve(db, &lane_fresh)
        })?;

        // Wait past verification TTL and project expired proof away from live cache.
        while now()? < until {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        store.db.call({
            let providers = providers.clone();
            move |db| providers.commit(db.transaction()?)
        })?;
        assert!(providers.valid_now(&route.id).is_err());

        // Negative control: ("reserved", "dispatched") MUST STILL reject expired TTL.
        let dispatch_after_expiry = store
            .db
            .write(move |db| grant_fresh.advance(db, &lane_fresh, "reserved", "dispatched"));
        assert!(
            matches!(dispatch_after_expiry, Err(Error::Stale | Error::Denied)),
            "reserved -> dispatched must still enforce fresh TTL: {dispatch_after_expiry:?}"
        );

        // Positive: two-stage native terminal ("dispatched", "draining") -> ("draining", "completed")
        // MUST both succeed using admission-time TTL while still validating live DB + binding_stamp.
        store.db.write(move |db| {
            grant.advance(db, &lane, "dispatched", "draining")?;
            grant.advance(db, &lane, "draining", "completed")
        })?;
        Ok(())
    }
}
