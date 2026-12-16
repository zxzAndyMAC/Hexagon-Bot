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
    pub(in crate::transport::wire::turns) fn vision_at(
        &self,
        route: &Route,
        time: SafeU64,
    ) -> Result<bool> {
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

impl Route {
    pub(in crate::transport::wire::turns) fn charge(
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
