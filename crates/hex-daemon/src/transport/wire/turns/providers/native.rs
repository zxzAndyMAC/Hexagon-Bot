//! Native CLI/ACP installation verification and host-attested selection binding.
use super::*;
use crate::platform::{Agent, Pin};
use hex_agent::cli_selection::{Evidence as CliEvidence, Product, Target, selection_args};
use hex_agent::live::Installation;

/// Fresh result from the authorized L2 provider-specific session probe.
/// A successful launch or ACP initialize is not session evidence.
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
            Agent::Agy => core::ProtocolAxis::Acp,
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
                    .is_some_and(|d| d < Duration::from_secs(30)),
        )?;
        Ok(e)
    }

    pub(super) fn verify(&self) -> Result<Installation> {
        let home = std::env::home_dir().ok_or(Error::Denied)?;
        let frozen = match self.agent {
            Agent::Codex => Installation::codex(),
            Agent::Claude => Installation::claude(),
            Agent::Gemini => Installation::gemini(),
            Agent::Agy => Installation::agy(),
            _ => return Err(Error::Denied),
        }
        .map_err(map_installation_error)?;
        let inspected = crate::platform::inspect(
            self.agent,
            &home,
            std::ffi::OsStr::new(""),
            self.id.try_into()?,
            1,
            Some(self.pin),
        )?
        .selected()?;
        let resolved = home
            .join(".local/bin")
            .join(self.agent.binary())
            .canonicalize()
            .map_err(|err| {
                if err.kind() == std::io::ErrorKind::NotFound {
                    Error::Rpc(ErrorCode::BackendUnavailable)
                } else {
                    Error::Io(err)
                }
            })?;
        require(resolved == inspected.path())?;
        Ok(frozen)
    }

    pub(super) fn bind(
        &self,
        model: Option<&NativeModel>,
        model_id: &str,
        requested: Option<hex_agent::EffortLevel>,
    ) -> Result<Installation> {
        let mut install = self.verify()?;
        if let Some(model) = model {
            if cli_product(self.agent) != Some(model.product) {
                return Err(Error::Denied);
            }
            let proof = model.evidence(self, model_id);
            install = install
                .with_selection(proof.target, requested, Some(&proof))
                .map_err(|_| Error::Denied)?;
        } else if requested.is_some() || requires_selection(self.agent) {
            return Err(Error::Denied);
        }
        Ok(install)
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
        let install = profile.verify()?;
        let (model, selection) = if let Some((product, proof)) = verified_proof {
            install
                .with_selection(proof.target, None, Some(proof))
                .map_err(|_| Error::Denied)?;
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
        Ok(Self(Some(Arc::new(Policy {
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
            })]),
        }))))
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
            }))
        };
        let providers = Providers(Some(Arc::new(Policy {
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
        })));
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
}
