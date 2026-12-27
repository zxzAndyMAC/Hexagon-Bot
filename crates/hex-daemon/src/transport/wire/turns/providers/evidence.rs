//! Resolve capabilities and prices against the exact trusted route, never catalog priors.
use super::*;
use std::sync::LazyLock;

static OFFICIAL_PRICING: LazyLock<hex_telemetry::PricingCatalog> =
    LazyLock::new(hex_telemetry::PricingCatalog::builtin_official);

/// Resolves built-in official pricing ONLY on exact canonical official HTTPS domains
/// and exact model IDs. Third-party relays/proxies or unknown models strictly return `None`
/// (`UnknownPricing`, never `$0.00`).
pub(in crate::transport::wire) fn lookup_official_price(
    endpoint_display: &str,
    model_id: &str,
    observed_at_ms: u64,
) -> Option<hex_telemetry::ModelPriceEntry> {
    OFFICIAL_PRICING
        .lookup_official(
            endpoint_display,
            model_id,
            core::TimestampMs::new(observed_at_ms),
        )
        .cloned()
}
impl Providers {
    pub(in crate::transport::wire::turns) fn vision(&self, id: &BackendId) -> Result<bool> {
        let Some(route) = self.route(id) else {
            return Ok(false);
        };
        self.vision_at(&route, now()?)
    }
    pub(in crate::transport::wire) fn vision_at(
        &self,
        route: &Route,
        time: SafeU64,
    ) -> Result<bool> {
        if route.is_tier2_direct_native_ready() {
            return Ok(route.live_probe().is_some_and(|l| !l.report.legacy_codex));
        }
        let evidence = self.evidence().ok_or(Error::Denied)?;
        let at = time.get();
        Ok(match &route.binding {
            Binding::Service(v, _, key, _) => {
                route.service_access_at(time).is_ok()
                    && evidence.service_vision(v, &route.model, *key, at)
            }
            Binding::Native(profile, Some(_)) if profile.agent == Agent::Codex => evidence
                .codex_vision(
                    &route.id,
                    profile.pin,
                    &profile.approved_version,
                    &route.model,
                    at,
                ),
            _ => false,
        })
    }
}

// Capabilities in a Codex model cache are evidence for that exact model only.
fn codex_images(home: &std::path::Path, selected: Option<&str>) -> Option<bool> {
    use nix::{
        fcntl::{OFlag, open, openat},
        sys::stat::Mode,
    };
    use std::io::Read;
    let flags = OFlag::O_RDONLY | OFlag::O_CLOEXEC | OFlag::O_NONBLOCK | OFlag::O_NOFOLLOW;
    let dir = open(
        &home.join(".codex"),
        flags | OFlag::O_DIRECTORY,
        Mode::empty(),
    )
    .ok()?;
    let file = std::fs::File::from(openat(&dir, "models_cache.json", flags, Mode::empty()).ok()?);
    let m = file.metadata().ok()?;
    if !m.is_file() || m.len() > 2 * 1024 * 1024 || m.len() == 0 {
        return None;
    }
    let mut data = vec![];
    file.take(m.len() + 1).read_to_end(&mut data).ok()?;
    if data.len() as u64 != m.len() {
        return None;
    }
    let cache: serde_json::Value = serde_json::from_slice(&data).ok()?;
    let models = cache["models"].as_array()?;
    let mut entries = models.iter().filter(|m| {
        m["visibility"] != "hide"
            && m["slug"].as_str().is_some_and(|id| {
                selected.is_none_or(|s| s == id || (s == "default" && m["is_default"] == true))
            })
    });
    let supports = |m: &serde_json::Value| {
        m["input_modalities"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == "image"))
    };
    if selected.is_none() {
        return Some(entries.any(supports));
    }
    Some(supports(entries.next()?) && entries.next().is_none())
}
impl Route {
    pub(in crate::transport::wire) fn accepts_images(
        self: &std::sync::Arc<Self>,
        store: &Store,
        home: &std::path::Path,
        model: Option<&str>,
    ) -> bool {
        if !self.is_tier2_direct_native_ready() {
            return true;
        }
        match self.native() {
            Some(Agent::Codex) => codex_images(home, model) == Some(true),
            Some(Agent::Claude) => model.is_none_or(|id| {
                id == "default"
                    || matches!(id, "sonnet" | "haiku" | "opus")
                    || id.starts_with("claude-")
            }),
            Some(Agent::Gemini | Agent::Agy | Agent::OpenCode) => {
                let Ok(proofs) = store.p2.acp_vision.lock() else {
                    return false;
                };
                let proof = proofs.get(&self.id).filter(|(route, seen, _)| {
                    route.ptr_eq(&std::sync::Arc::downgrade(self))
                        && model.is_none_or(|m| m == seen)
                });
                // A first launch can negotiate capability but cannot send a prompt before the handshake.
                proof.map_or(model.is_some(), |(_, _, supported)| *supported)
            }
            _ => false,
        }
    }
    pub(in crate::transport::wire) fn charge(
        &self,
        providers: &Providers,
        subscription: bool,
        input: u32,
        output: u32,
    ) -> Result<(spend::Cost, Option<hex_telemetry::ModelPriceEntry>)> {
        use spend::Cost;
        let price = match &self.binding {
            Binding::Service(_, _, None, _) => {
                self.service_access()?;
                return Ok((Cost::Local, None));
            }
            Binding::Native(..) if subscription => return Ok((Cost::Subscription, None)),
            Binding::Service(v, _, key, _) => {
                let ts = now()?.get();
                providers
                    .evidence()
                    .ok_or(Error::Denied)?
                    .price(v, &self.model, *key, ts)
                    .cloned()
                    .or_else(|| {
                        v.enabled
                            .then(|| lookup_official_price(&v.endpoint_display, &self.model, ts))
                            .flatten()
                    })
            }
            Binding::Https(url, _, _) => lookup_official_price(url, &self.model, now()?.get()),
            Binding::Loopback(_, _, rate) => rate.map(|rate| hex_telemetry::ModelPriceEntry {
                provider_id: self.id.to_string(),
                model_id: self.model.clone(),
                currency: hex_telemetry::CurrencyCode::usd(),
                effective_from: core::TimestampMs::new(0),
                input_micro_usd_per_1m: 0,
                output_micro_usd_per_1m: rate,
                cache_read_micro_usd_per_1m: 0,
                cache_write_micro_usd_per_1m: 0,
            }),
            _ => None,
        };
        let cost = match &self.binding {
            Binding::Service(_, model, ..) => {
                model.context_window.map_or(Cost::Metered(None), |window| {
                    Cost::tokens(price.as_ref(), window, output)
                })
            }
            _ => Cost::tokens(price.as_ref(), input, output),
        };
        Ok((cost, price))
    }
}
