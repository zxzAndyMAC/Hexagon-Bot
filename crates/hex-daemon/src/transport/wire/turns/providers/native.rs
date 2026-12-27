//! Native CLI/ACP installation verification and host-attested selection binding.
use super::*;
use crate::platform::{Agent, Pin, probe_cache::Live};
use hex_agent::cli_selection::{Evidence as CliEvidence, Product, Target, selection_args};
use hex_agent::live::Installation;

/// Fresh result from the authorized L2 provider-specific session probe.
/// A successful launch or ACP initialize is not session evidence.
#[derive(Clone)]
pub struct NativeEvidence {
    pub pin: Pin,
    pub version: String,
    pub observed: Instant,
    pub auth: hex_agent::Auth,
    pub session_ready: hex_agent::Ready,
    pub protocol: core::ProtocolAxis,
}

pub(super) struct NativeModel {
    product: Product,
    binary: core::ContentDigest,
    levels: Vec<hex_agent::EffortLevel>,
    pub(super) spec: EffortSpec,
}

impl NativeModel {
    pub(super) fn binary_hex(&self) -> String {
        self.binary.to_hex()
    }

    fn evidence<'a>(&'a self, profile: &'a NativeProfile, model: &'a str) -> CliEvidence<'a> {
        CliEvidence {
            target: Target {
                product: self.product,
                version: &profile.approved_version,
                binary: self.binary,
                model,
            },
            levels: &self.levels,
        }
    }
}

pub(in crate::transport::wire) struct DynamicNative {
    pub live: Arc<Live>,
    pub canonical_path: std::path::PathBuf,
    pub binary_sha256: core::ContentDigest,
    pub verified_node: Option<(std::path::PathBuf, core::ContentDigest)>,
    pub available_models: Vec<String>,
    pub model_catalog: Vec<crate::platform::model_probe::ProbedModel>,
    pub home: Option<std::path::PathBuf>,
}

impl DynamicNative {
    pub(super) fn entry(&self, id: &str) -> Option<&crate::platform::model_probe::ProbedModel> {
        self.model_catalog
            .iter()
            .find(|m| m.id == id || m.wire_variants.iter().any(|(_, wire)| wire == id))
    }
}
#[derive(Clone)]
pub struct NativeProfile {
    pub approved_version: String,
    pub probe: Arc<dyn Fn() -> Result<NativeEvidence> + Send + Sync>,
    pub id: Uuid,
    pub agent: Agent,
    pub pin: Pin,
}

fn cli_product(agent: Agent) -> Option<Product> {
    match agent {
        Agent::Codex => Some(Product::Codex),
        Agent::Claude => Some(Product::Claude),
        Agent::Gemini => Some(Product::Gemini),
        _ => None,
    }
}

fn requires_selection(agent: Agent) -> bool {
    matches!(agent, Agent::Claude | Agent::Gemini)
}

fn supported_levels(proof: &CliEvidence<'_>) -> Vec<hex_agent::EffortLevel> {
    proof
        .levels
        .iter()
        .copied()
        .filter(|level| selection_args(proof.target, Some(*level), Some(proof)).is_ok())
        .collect()
}

fn map_installation_error(err: hex_agent::AgentError) -> Error {
    match err {
        hex_agent::AgentError::Unavailable => Error::Rpc(ErrorCode::BackendUnavailable),
        _ => Error::Denied,
    }
}

impl NativeProfile {
    pub(super) fn evidence(&self) -> Result<NativeEvidence> {
        let e = (self.probe)()?;
        let expected = match self.agent {
            Agent::Agy | Agent::OpenCode => core::ProtocolAxis::Acp,
            Agent::Codex | Agent::Claude | Agent::Gemini => core::ProtocolAxis::Cli,
            _ => return Err(Error::Denied),
        };
        require(
            e.version == self.approved_version
                && e.pin == self.pin
                && e.protocol == expected
                && e.auth == hex_agent::Auth::Authenticated
                && e.session_ready == hex_agent::Ready::Ready
                && Instant::now()
                    .checked_duration_since(e.observed)
                    .is_some_and(|d| d < crate::platform::probe::CACHE_TTL),
        )?;
        Ok(e)
    }

    fn fixed(&self) -> Result<std::path::PathBuf> {
        match self.agent {
            Agent::Codex => Installation::codex(),
            Agent::Claude => Installation::claude(),
            Agent::Gemini => Installation::gemini(),
            Agent::Agy => Installation::agy(),
            Agent::OpenCode => Installation::opencode(),
            _ => return Err(Error::Denied),
        }
        .map_err(map_installation_error)?;
        let launcher = std::env::home_dir()
            .ok_or(Error::Denied)?
            .join(".local/bin")
            .join(self.agent.binary());
        let resolved = launcher.canonicalize()?;
        if self.agent == Agent::Claude
            && resolved != launcher
            && resolved.file_name() != Some(self.approved_version.as_ref())
        {
            return Err(Error::Denied);
        }
        Ok(resolved)
    }

    fn inspected(&self) -> Result<crate::platform::AgentRef> {
        let resolved = self.fixed()?;
        let home = std::env::home_dir().ok_or(Error::Denied)?;
        let inspected = crate::platform::inspect(
            self.agent,
            &home,
            std::ffi::OsStr::new(""),
            self.id.try_into()?,
            1,
            Some(self.pin),
        )?
        .selected()?;
        require(resolved == inspected.path())?;
        Ok(inspected)
    }

    pub(super) fn verify(&self) -> Result<Installation> {
        let inspected = self.inspected()?;
        let home = std::env::home_dir().ok_or(Error::Denied)?;
        let resolved = inspected.path().to_owned();
        Installation::from_verified_path_with_home(
            self.agent.binary(),
            home,
            resolved,
            inspected.binary_sha256(),
            inspected
                .verified_node()
                .map(|n| (n.path.clone(), n.sha256)),
        )
        .map_err(map_installation_error)
    }

    pub(super) fn verify_with(&self, dynamic: Option<&DynamicNative>) -> Result<Installation> {
        if let Some(spec) = dynamic {
            let live_ok = if spec.live.direct() {
                spec.live.direct_live()
            } else {
                spec.live.current()
            };
            require(live_ok && spec.live.installation.pin() == self.pin)?;
            spec.live.installation.verify_content()?;
            if !matches!(
                self.agent,
                Agent::Codex | Agent::Claude | Agent::Gemini | Agent::Agy | Agent::OpenCode
            ) {
                return Err(Error::Denied);
            }
            let install = if let Some(home) = &spec.home {
                Installation::from_verified_path_with_home(
                    self.agent.binary(),
                    home.clone(),
                    spec.canonical_path.clone(),
                    spec.binary_sha256,
                    spec.verified_node.clone(),
                )
            } else {
                Installation::from_verified_path(
                    self.agent.binary(),
                    spec.canonical_path.clone(),
                    spec.binary_sha256,
                    spec.verified_node.clone(),
                )
            }
            .map_err(map_installation_error)?;
            return Ok(install);
        }
        self.verify()
    }

    pub(super) fn bind(
        &self,
        model: Option<&NativeModel>,
        dynamic: Option<&DynamicNative>,
        model_id: &str,
        requested: Option<hex_agent::EffortLevel>,
    ) -> Result<Installation> {
        let install = self.verify_with(dynamic)?;
        if let Some(model) = model {
            if cli_product(self.agent) != Some(model.product) {
                return Err(Error::Denied);
            }
            let proof = model.evidence(self, model_id);
            return install
                .with_selection(proof.target, requested, Some(&proof))
                .map_err(|_| Error::Denied);
        }
        if let Some(spec) = dynamic {
            if model_id == "default" && requested.is_none() {
                return Ok(install);
            }
            let entry = spec.entry(model_id);
            require(entry.is_some() || spec.available_models.iter().any(|m| m == model_id))?;
            if matches!(self.agent, Agent::Agy | Agent::OpenCode) {
                let level = requested
                    .map(|l| {
                        selection::LEVELS
                            .into_iter()
                            .find(|(_, v)| *v == l)
                            .map(|p| p.0)
                            .ok_or(Error::Denied)
                    })
                    .transpose()?;
                let wire = match entry {
                    Some(m) => m.resolve(model_id, level).ok_or(Error::Denied)?,
                    None if level.is_none() => model_id.into(),
                    _ => return Err(Error::Denied),
                };
                return install.with_acp_model(wire).map_err(|_| Error::Denied);
            }
            let levels: Vec<_> = match entry.map(|m| &m.effort_spec) {
                Some(EffortSpec::Levels { values, .. }) => selection::LEVELS
                    .into_iter()
                    .filter(|(level, _)| values.iter().any(|v| v == level.as_str()))
                    .map(|(_, level)| level)
                    .collect(),
                _ => Vec::new(),
            };
            let Some(product) = cli_product(self.agent) else {
                return Err(Error::Denied);
            };
            let proof = CliEvidence {
                target: Target {
                    product,
                    version: &self.approved_version,
                    binary: spec.binary_sha256,
                    model: model_id,
                },
                levels: &levels,
            };
            return install
                .with_selection(proof.target, requested, Some(&proof))
                .map_err(|_| Error::Denied);
        }
        require(requested.is_none())?;
        if model_id == "default" || !requires_selection(self.agent) {
            return Ok(install);
        }
        Err(Error::Denied)
    }
}

impl Route {
    pub(in crate::transport::wire) fn explicit_native(&self) -> bool {
        self.native().is_some() && self.dynamic_native.is_none()
    }

    pub(in crate::transport::wire) fn session_sample(&self) -> Result<NativeEvidence> {
        let Binding::Native(profile, _) = &self.binding else {
            return Err(Error::Denied);
        };
        profile.evidence()
    }

    pub(in crate::transport::wire) fn native_installation(
        &self,
    ) -> Result<crate::platform::AgentRef> {
        if let Some(live) = self.live_probe() {
            let live_ok = if live.direct() {
                live.direct_live()
            } else {
                live.current()
            };
            require(live_ok)?;
            return Ok(live.installation.clone());
        }
        let Binding::Native(p, _) = &self.binding else {
            return Err(Error::Denied);
        };
        p.inspected()
    }

    /// Tier-2-aware pre-dispatch readiness check (`INV-D78-04`):
    /// - When `direct` is true and this route is a Tier 2 `direct()` native route,
    ///   bypasses the 25s `CACHE_TTL` while still enforcing `!retired`, `epoch`,
    ///   `!direct_revoked`, `pin`, controlled root, trust tier, `current_identity`,
    ///   `verify_content`, and honest `AuthExpired`/`BackendUnavailable` mapping.
    /// - Tier 1 non-direct routes and HTTP routes strictly delegate to `self.readiness()`
    ///   (preserving `< 25s CACHE_TTL`).
    pub(in crate::transport::wire::turns) fn dispatch_readiness(
        &self,
        direct: bool,
    ) -> Result<(hex_agent::Auth, hex_agent::Ready, core::ProtocolAxis)> {
        if direct
            && let Binding::Native(profile, _) = &self.binding
            && let Some(live) = self.live_probe()
            && live.direct()
        {
            let expected = match profile.agent {
                Agent::Agy | Agent::OpenCode => core::ProtocolAxis::Acp,
                Agent::Codex | Agent::Claude | Agent::Gemini => core::ProtocolAxis::Cli,
                _ => return Err(Error::Denied),
            };
            require(
                live.direct_live()
                    && live.installation.pin() == profile.pin
                    && live.installation.in_controlled_root()
                    && live.installation.trust_tier()
                        != crate::platform::TrustTier::UserLocalUnsigned
                    && live.installation.current_identity(),
            )?;
            live.installation.verify_content()?;
            return match live.report.auth {
                crate::platform::Auth::Authenticated => Ok((
                    hex_agent::Auth::Authenticated,
                    hex_agent::Ready::Ready,
                    expected,
                )),
                crate::platform::Auth::SignedOut | crate::platform::Auth::Expired => {
                    Err(Error::Rpc(ErrorCode::AuthExpired))
                }
                crate::platform::Auth::Unknown => Err(Error::Rpc(ErrorCode::BackendUnavailable)),
                _ => Err(Error::Denied),
            };
        }
        self.readiness()
    }

    pub(in crate::transport::wire::turns) fn same_pinned_direct_route(&self, other: &Self) -> bool {
        let (Some(a), Some(b)) = (self.live_probe(), other.live_probe()) else {
            return false;
        };
        self.id == other.id
            && a.direct()
            && b.direct()
            && b.direct_live()
            && a.installation.pin() == b.installation.pin()
            && a.installation.path() == b.installation.path()
            && b.installation.in_controlled_root()
            && b.installation.trust_tier() != crate::platform::TrustTier::UserLocalUnsigned
            && b.installation.current_identity()
            && b.report.auth == crate::platform::Auth::Authenticated
    }

    pub(in crate::transport::wire) fn live_probe(&self) -> Option<&Arc<Live>> {
        self.dynamic_native.as_ref().map(|spec| &spec.live)
    }

    pub(in crate::transport::wire) fn native_dynamic(
        profile: NativeProfile,
        dynamic: DynamicNative,
    ) -> Result<Self> {
        require(matches!(
            profile.agent,
            Agent::Codex | Agent::Claude | Agent::Gemini | Agent::Agy | Agent::OpenCode
        ))?;
        let v = &profile.approved_version;
        require(
            v.len() <= 64
                && v.split('.').count() == 3
                && v.split('.').all(|x| x.parse::<u32>().is_ok()),
        )?;
        let model = if matches!(profile.agent, Agent::Agy | Agent::OpenCode) {
            dynamic
                .available_models
                .first()
                .cloned()
                .unwrap_or_else(|| "default".into())
        } else {
            "default".into()
        };
        let id = BackendId::new(profile.id.to_string());
        Ok(Self {
            pool: id.to_string(),
            id,
            model,
            composer: false,
            api: Api::OpenAiChat,
            binding: Binding::Native(profile, None),
            dynamic_native: Some(Box::new(dynamic)),
        })
    }
}

impl Providers {
    pub(in crate::transport) fn native(
        key: [u8; 32],
        profile: NativeProfile,
        proof: Option<&CliEvidence<'_>>,
        evidence: Evidence,
    ) -> Result<Self> {
        let v = &profile.approved_version;
        require(
            v.len() <= 64
                && v.split('.').count() == 3
                && v.split('.').all(|x| x.parse::<u32>().is_ok()),
        )?;
        let expected_product = cli_product(profile.agent);
        let verified_proof = match (expected_product, proof) {
            (Some(product), Some(proof)) => {
                if proof.target.product != product
                    || proof.target.version != profile.approved_version
                {
                    return Err(Error::Denied);
                }
                Some((product, proof))
            }
            (Some(_), None) if requires_selection(profile.agent) => return Err(Error::Denied),
            (None, Some(_)) => return Err(Error::Denied),
            _ => None,
        };
        let binary = proof.map(|p| p.target.binary);
        profile.pin.preflight(
            profile.agent,
            profile.id.try_into()?,
            &profile.fixed()?,
            binary,
        )?;
        let (model, selection) = if let Some((product, proof)) = verified_proof {
            selection_args(proof.target, None, Some(proof)).map_err(|_| Error::Denied)?;
            let levels = supported_levels(proof);
            let spec = selection::levels(&levels);
            (
                proof.target.model.to_owned(),
                Some(Box::new(NativeModel {
                    product,
                    levels,
                    binary: proof.target.binary,
                    spec,
                })),
            )
        } else {
            ("native".to_owned(), None)
        };
        let gate = AuthGate::new(key);
        let challenge = gate.challenge()?;
        let app_proof = crate::auth::AppKey::new(key).prove(challenge.bytes());
        let session = gate.accept(challenge, &app_proof)?;
        Ok(Self(
            Some(Arc::new(Policy {
                registry: Default::default(),
                controls: None,
                gate,
                session,
                vault: None,
                evidence: Arc::new(evidence),
                routes: std::sync::RwLock::new(vec![Arc::new(Route {
                    id: BackendId::new(profile.id.to_string()),
                    model,
                    pool: profile.id.to_string(),
                    composer: false,
                    api: Api::OpenAiChat,
                    binding: Binding::Native(profile, selection),
                    dynamic_native: None,
                })]),
            })),
            None,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::HostServices;
    use hex_agent::EffortLevel;

    fn dummy_pin(agent: Agent, id: Uuid) -> Result<Pin> {
        let raw = serde_json::json!({
            "fingerprint": vec![7u8; 32],
            "agent": agent,
            "profile": id.to_string(),
            "adapter": 1u32,
        });
        serde_json::from_value(raw).map_err(|_| Error::Invalid)
    }

    #[test]
    fn supported_levels_enforces_gemini_model_only_and_claude_non_minimal() {
        let binary = core::sha256(b"fixture-binary");
        let all = [
            EffortLevel::Minimal,
            EffortLevel::Low,
            EffortLevel::Medium,
            EffortLevel::High,
            EffortLevel::XHigh,
        ];
        let gemini = CliEvidence {
            target: Target {
                product: Product::Gemini,
                version: "0.38.0",
                binary,
                model: "gemini-2.5-pro",
            },
            levels: &all,
        };
        assert!(supported_levels(&gemini).is_empty());
        assert_eq!(
            selection::levels(&supported_levels(&gemini)),
            EffortSpec::Unknown
        );

        let claude = CliEvidence {
            target: Target {
                product: Product::Claude,
                version: "2.1.248",
                binary,
                model: "claude-sonnet",
            },
            levels: &all,
        };
        assert_eq!(
            supported_levels(&claude),
            vec![
                EffortLevel::Low,
                EffortLevel::Medium,
                EffortLevel::High,
                EffortLevel::XHigh,
            ]
        );
    }

    #[test]
    fn switchover_to_claude_or_gemini_rejects_staged_images_fail_closed() -> Result<()> {
        let gate = AuthGate::new([5; 32]);
        let challenge = gate.challenge()?;
        let proof = crate::auth::AppKey::new([5; 32]).prove(challenge.bytes());
        let session = gate.accept(challenge, &proof)?;
        let until = now()?.get() + 300_000;
        let codex_id = Uuid::now_v7();
        let claude_id = Uuid::now_v7();
        let gemini_id = Uuid::now_v7();
        let codex_pin = dummy_pin(Agent::Codex, codex_id)?;
        let claude_pin = dummy_pin(Agent::Claude, claude_id)?;
        let gemini_pin = dummy_pin(Agent::Gemini, gemini_id)?;
        // Even if host evidence populates codex_vision for Claude/Gemini IDs,
        // vision_at MUST reject non-Codex native routes.
        let evidence = HostServices::default()
            .with_codex_vision(
                BackendId::new(codex_id.to_string()),
                codex_pin,
                "1.0.0".into(),
                "codex-m".into(),
                until,
            )?
            .with_codex_vision(
                BackendId::new(claude_id.to_string()),
                claude_pin,
                "2.1.248".into(),
                "claude-m".into(),
                until,
            )?
            .with_codex_vision(
                BackendId::new(gemini_id.to_string()),
                gemini_pin,
                "0.38.0".into(),
                "gemini-m".into(),
                until,
            )?
            .evidence;
        let mk_route = |id: Uuid, agent: Agent, pin: Pin, version: &str, model: &str| {
            let product = cli_product(agent).ok_or(Error::Invalid)?;
            Ok::<_, Error>(Arc::new(Route {
                id: BackendId::new(id.to_string()),
                model: model.into(),
                pool: id.to_string(),
                composer: false,
                api: Api::OpenAiChat,
                binding: Binding::Native(
                    NativeProfile {
                        approved_version: version.into(),
                        probe: Arc::new(|| Err(Error::Denied)),
                        id,
                        agent,
                        pin,
                    },
                    Some(Box::new(NativeModel {
                        product,
                        binary: core::sha256(b"bin"),
                        levels: vec![],
                        spec: EffortSpec::Unknown,
                    })),
                ),
                dynamic_native: None,
            }))
        };
        let providers = Providers(
            Some(Arc::new(Policy {
                registry: Default::default(),
                controls: None,
                gate,
                session,
                vault: None,
                evidence: Arc::new(evidence),
                routes: std::sync::RwLock::new(vec![
                    mk_route(codex_id, Agent::Codex, codex_pin, "1.0.0", "codex-m")?,
                    mk_route(claude_id, Agent::Claude, claude_pin, "2.1.248", "claude-m")?,
                    mk_route(gemini_id, Agent::Gemini, gemini_pin, "0.38.0", "gemini-m")?,
                ]),
            })),
            None,
        );
        let resources = input::Resources::with_test_image();
        assert!(
            resources
                .check(&providers, &BackendId::new(codex_id.to_string()))
                .is_ok()
        );
        for target in [claude_id, gemini_id] {
            let id = BackendId::new(target.to_string());
            assert!(!providers.vision(&id)?);
            assert!(matches!(
                resources.check(&providers, &id),
                Err(Error::Rpc(ErrorCode::Unsupported))
            ));
        }
        Ok(())
    }

    #[test]
    fn dynamic_native_selectable_and_bind_model_verify_listed_and_reject_unlisted() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir_in("/tmp")?;
        let home = tmp.path().join("home");
        let bin = home.join(".local/bin");
        std::fs::create_dir_all(&bin)?;
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700))?;
        std::fs::set_permissions(home.join(".local"), std::fs::Permissions::from_mode(0o700))?;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700))?;

        let gate = AuthGate::new([8; 32]);
        let challenge = gate.challenge()?;
        let proof = crate::auth::AppKey::new([8; 32]).prove(challenge.bytes());
        let session = gate.accept(challenge, &proof)?;

        let mk_dyn =
            |agent: Agent, version: &str, models: &[&str]| -> Result<(BackendId, Arc<Route>)> {
                let p = bin.join(agent.binary());
                std::fs::write(&p, b"#!/bin/sh\necho ok\n")?;
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700))?;
                let canonical = p.canonicalize()?;
                let sha = core::sha256(&std::fs::read(&canonical)?);
                let id = Uuid::now_v7();
                let installation = crate::platform::inspect(
                    agent,
                    &home,
                    std::ffi::OsStr::new(""),
                    id.try_into()?,
                    1,
                    None,
                )?
                .selected()?;
                let pin = installation.pin();
                let profile = NativeProfile {
                    approved_version: version.into(),
                    probe: Arc::new(|| Err(Error::Denied)),
                    id,
                    agent,
                    pin,
                };
                let report = crate::platform::probe::ProbeReport {
                    legacy_codex: false,
                    model_catalog: Vec::new(),
                    version: Some(version.to_owned()),
                    auth: crate::platform::Auth::Authenticated,
                    protocol: crate::platform::Protocol::Cli,
                    available_models: models.iter().map(|s| (*s).to_owned()).collect(),
                    observed: Instant::now(),
                };
                let dynamic = DynamicNative {
                    live: Arc::new(Live::new(
                        installation,
                        report,
                        crate::platform::probe::cache_epoch(),
                    )),
                    canonical_path: canonical,
                    binary_sha256: sha,
                    verified_node: None,
                    available_models: models.iter().map(|s| (*s).to_owned()).collect(),
                    model_catalog: Vec::new(),
                    home: Some(home.clone()),
                };
                let route = Arc::new(Route::native_dynamic(profile, dynamic)?);
                Ok((route.id.clone(), route))
            };

        let (claude_id, claude_route) =
            mk_dyn(Agent::Claude, "2.1.346", &["default", "sonnet", "opus"])?;
        let (gemini_id, gemini_route) = mk_dyn(
            Agent::Gemini,
            "0.38.1",
            &["default", "gemini-2.5-pro", "gemini-2.5-flash"],
        )?;
        let (agy_id, agy_route) = mk_dyn(Agent::Agy, "1.4.2", &["gemini-2.5-pro"])?;

        let providers = Providers(
            Some(Arc::new(Policy {
                registry: Default::default(),
                controls: None,
                gate,
                session,
                vault: None,
                evidence: Default::default(),
                routes: std::sync::RwLock::new(vec![claude_route, gemini_route, agy_route]),
            })),
            None,
        );

        let slot = |backend_id: &BackendId, model_id: &str| FallbackSlot {
            backend_id: backend_id.clone(),
            model_id: model_id.into(),
            effort: None,
            permission_profile: None,
            health: FallbackSlotHealth::Ready,
        };

        assert!(providers.selectable(&slot(&claude_id, "sonnet"), true, &[]));
        assert!(providers.selectable(&slot(&claude_id, "default"), true, &[]));
        assert!(!providers.selectable(&slot(&claude_id, "evil-unlisted-model"), true, &[]));
        assert!(providers.selectable(&slot(&gemini_id, "gemini-2.5-pro"), true, &[]));
        assert!(!providers.selectable(&slot(&gemini_id, "evil-unlisted-model"), true, &[]));
        assert!(providers.selectable(&slot(&agy_id, "gemini-2.5-pro"), true, &[]));
        assert!(!providers.selectable(&slot(&agy_id, "evil-unlisted-model"), true, &[]));

        let mut guard = zeroize::Zeroizing::new(Vec::new());
        assert!(
            providers
                .bind_model(&claude_id, Some("sonnet"), &mut guard, None)
                .is_ok()
        );
        assert!(
            providers
                .bind_model(&claude_id, Some("default"), &mut guard, None)
                .is_ok()
        );
        assert!(
            providers
                .bind_model(&claude_id, Some("evil-unlisted-model"), &mut guard, None)
                .is_err()
        );
        assert!(
            providers
                .bind_model(&claude_id, Some("sonnet"), &mut guard, Some("high"))
                .is_err()
        );
        assert!(
            providers
                .bind_model(&gemini_id, Some("gemini-2.5-pro"), &mut guard, None)
                .is_ok()
        );
        assert!(
            providers
                .bind_model(&gemini_id, Some("evil-unlisted-model"), &mut guard, None)
                .is_err()
        );
        assert!(
            providers
                .bind_model(&agy_id, Some("gemini-2.5-pro"), &mut guard, None)
                .is_ok()
        );
        assert!(
            providers
                .bind_model(&agy_id, Some("evil-unlisted-model"), &mut guard, None)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn d78_dispatch_readiness_and_same_pinned_direct_route_honor_tier1_vs_tier2() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::Builder::new()
            .prefix("hx-d78-prov-")
            .tempdir_in("/private/tmp")?;
        let base = tmp.path().canonicalize()?;
        let home = base.join("home");
        let bin = home.join(".local/bin");
        std::fs::create_dir_all(&bin)?;
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700))?;
        std::fs::set_permissions(home.join(".local"), std::fs::Permissions::from_mode(0o700))?;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700))?;
        let codex_bin = bin.join("codex");
        std::fs::write(&codex_bin, "#!/bin/sh\necho 0.177.4\n")?;
        std::fs::set_permissions(&codex_bin, std::fs::Permissions::from_mode(0o700))?;

        let id = Uuid::now_v7();
        let inst = crate::platform::inspect(
            Agent::Codex,
            &home,
            std::ffi::OsStr::new(""),
            id.try_into()?,
            1,
            None,
        )?
        .selected()?;
        let stale = Instant::now()
            .checked_sub(Duration::from_secs(40))
            .ok_or(Error::Stale)?;
        let mk_route = |direct: bool,
                        auth: crate::platform::Auth,
                        observed: Instant|
         -> Result<(Arc<Live>, Arc<Route>)> {
            let report = crate::platform::probe::ProbeReport {
                legacy_codex: false,
                version: Some("0.177.4".into()),
                auth,
                protocol: crate::platform::Protocol::Cli,
                available_models: vec!["gpt-5.4".into()],
                model_catalog: vec![],
                observed,
            };
            let mut live = Live::new(inst.clone(), report, crate::platform::probe::cache_epoch());
            if direct {
                live.execution =
                    Some(crate::platform::direct_launch::Execution { home: home.clone() });
            }
            let live = Arc::new(live);
            let ev = live.clone();
            let pin = inst.pin();
            let profile = NativeProfile {
                approved_version: "0.177.4".into(),
                probe: Arc::new(move || {
                    require(ev.current())?;
                    Ok(NativeEvidence {
                        pin,
                        version: "0.177.4".into(),
                        observed: ev.observed()?,
                        auth: hex_agent::Auth::Authenticated,
                        session_ready: hex_agent::Ready::Ready,
                        protocol: core::ProtocolAxis::Cli,
                    })
                }),
                id,
                agent: Agent::Codex,
                pin,
            };
            let dynamic = DynamicNative {
                live: live.clone(),
                canonical_path: inst.path().to_path_buf(),
                binary_sha256: inst.binary_sha256(),
                verified_node: None,
                available_models: vec!["gpt-5.4".into()],
                model_catalog: vec![],
                home: Some(home.clone()),
            };
            Ok((live, Arc::new(Route::native_dynamic(profile, dynamic)?)))
        };

        // Tier 2 stale route (> 25s) passes dispatch_readiness(true) & verify_with & native_installation.
        let (live_t2, route_t2) = mk_route(true, crate::platform::Auth::Authenticated, stale)?;
        assert!(!live_t2.current());
        assert!(route_t2.dispatch_readiness(true).is_ok());
        assert!(route_t2.native_installation().is_ok());
        // Same-pin refreshed Arc<Route> matches via same_pinned_direct_route.
        let (_live_t2_b, route_t2_b) =
            mk_route(true, crate::platform::Auth::Authenticated, Instant::now())?;
        assert!(!Arc::ptr_eq(&route_t2, &route_t2_b));
        assert!(route_t2.same_pinned_direct_route(&route_t2_b));

        // Tier 1 non-direct stale route (> 25s) STRICTLY fails closed!
        let (_live_t1, route_t1) = mk_route(false, crate::platform::Auth::Authenticated, stale)?;
        assert!(route_t1.dispatch_readiness(false).is_err());
        assert!(route_t1.dispatch_readiness(true).is_err());
        assert!(route_t1.native_installation().is_err());
        assert!(!route_t2.same_pinned_direct_route(&route_t1));

        // Honest error mapping for Tier 2 auth states.
        let (_, route_out) = mk_route(true, crate::platform::Auth::SignedOut, stale)?;
        assert!(matches!(
            route_out.dispatch_readiness(true),
            Err(Error::Rpc(ErrorCode::AuthExpired))
        ));
        let (_, route_unk) = mk_route(true, crate::platform::Auth::Unknown, stale)?;
        assert!(matches!(
            route_unk.dispatch_readiness(true),
            Err(Error::Rpc(ErrorCode::BackendUnavailable))
        ));

        // Revoked / tampered Tier 2 route fails closed immediately.
        live_t2.revoke_direct();
        assert!(route_t2.dispatch_readiness(true).is_err());
        Ok(())
    }
}
