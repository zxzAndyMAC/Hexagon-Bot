//! Only the launcher can supply these capabilities. No protocol value is an attestation.
use super::*;
use crate::platform::Pin;
use hex_telemetry::pricing::{CurrencyCode, ModelPriceEntry};

#[derive(PartialEq, Eq)]
struct Binding {
    id: ServiceId,
    rev: SafeU64,
    endpoint: String,
    protocol: Protocol,
    model: String,
    key: Option<Uuid>,
}
impl Binding {
    fn new(v: &ServiceView, model: &str, key: Option<Uuid>) -> Result<Self> {
        valid(!model.trim().is_empty() && model.len() <= 256 && !v.id.as_str().is_empty())?;
        Ok(Self {
            id: v.id.clone(),
            rev: v.rev,
            endpoint: v.endpoint_display.clone(),
            protocol: v.protocol,
            model: model.into(),
            key,
        })
    }
    fn matches(&self, v: &ServiceView, model: &str, key: Option<Uuid>) -> bool {
        v.enabled
            && self.id == v.id
            && self.rev == v.rev
            && self.endpoint == v.endpoint_display
            && self.protocol == v.protocol
            && self.key == key
            && self.model == model
    }
}

struct Price {
    binding: Binding,
    entry: ModelPriceEntry,
    expires: u64,
    image_micro_usd: Option<u64>,
}
struct CodexVision {
    id: BackendId,
    pin: Pin,
    version: String,
    model: String,
    until: u64,
}

#[derive(Default)]
pub(in crate::transport) struct Evidence {
    pub(in crate::transport::wire) efforts: Vec<(ServiceId, SafeU64, hex_agent::ConfirmedEffort)>,
    pub(in crate::transport::wire) pools: HashMap<(ServiceId, SafeU64, String), Uuid>,
    vision: Vec<(Binding, Option<u64>)>,
    codex: Vec<CodexVision>,
    prices: Vec<Price>,
}

impl HostServices {
    pub fn with_service_vision(
        mut self,
        v: &ServiceView,
        model: &str,
        key: Option<Uuid>,
        until: Option<u64>,
    ) -> Result<Self> {
        let binding = Binding::new(v, model, key)?;
        valid(!self.evidence.vision.iter().any(|(b, _)| b == &binding))?;
        self.evidence.vision.push((binding, until));
        Ok(self)
    }
    pub fn with_codex_vision(
        mut self,
        id: BackendId,
        pin: Pin,
        version: String,
        model: String,
        until: u64,
    ) -> Result<Self> {
        valid(
            !version.is_empty()
                && !model.trim().is_empty()
                && !self
                    .evidence
                    .codex
                    .iter()
                    .any(|c| c.id == id && c.model == model),
        )?;
        self.evidence.codex.push(CodexVision {
            id,
            pin,
            version,
            model,
            until,
        });
        Ok(self)
    }
    pub fn with_service_price(
        mut self,
        v: &ServiceView,
        key: Option<Uuid>,
        entry: ModelPriceEntry,
        expires: u64,
        image_micro_usd: Option<u64>,
    ) -> Result<Self> {
        let binding = Binding::new(v, &entry.model_id, key)?;
        valid(
            entry.currency == CurrencyCode::usd()
                && !entry.provider_id.is_empty()
                && entry.effective_from.as_u64() < expires
                && !self.evidence.prices.iter().any(|p| {
                    p.binding == binding && p.entry.effective_from == entry.effective_from
                }),
        )?;
        self.evidence.prices.push(Price {
            binding,
            entry,
            expires,
            image_micro_usd,
        });
        Ok(self)
    }
}

impl Evidence {
    pub(in crate::transport::wire) fn service_vision(
        &self,
        v: &ServiceView,
        model: &str,
        key: Option<Uuid>,
        at: u64,
    ) -> bool {
        self.vision
            .iter()
            .any(|(b, until)| b.matches(v, model, key) && until.is_none_or(|t| at < t))
    }
    pub(in crate::transport::wire) fn codex_vision(
        &self,
        id: &BackendId,
        pin: Pin,
        version: &str,
        model: &str,
        at: u64,
    ) -> bool {
        self.codex.iter().any(|c| {
            c.id == *id && c.pin == pin && c.version == version && c.model == model && at < c.until
        })
    }
    fn rate(&self, v: &ServiceView, model: &str, key: Option<Uuid>, at: u64) -> Option<&Price> {
        self.prices
            .iter()
            .filter(|p| p.binding.matches(v, model, key) && p.entry.effective_from.as_u64() <= at)
            .max_by_key(|p| p.entry.effective_from)
            .filter(|p| at < p.expires)
    }
    pub(in crate::transport::wire) fn price(
        &self,
        v: &ServiceView,
        model: &str,
        key: Option<Uuid>,
        at: u64,
    ) -> Option<&ModelPriceEntry> {
        self.rate(v, model, key, at).map(|p| &p.entry)
    }
    pub(in crate::transport::wire) fn image_price(
        &self,
        v: &ServiceView,
        model: &str,
        key: Option<Uuid>,
        at: u64,
    ) -> Option<u64> {
        self.rate(v, model, key, at)?.image_micro_usd
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn price_and_vision_never_outlive_a_binding() -> Result<()> {
        let v = ServiceView {
            id: ServiceId::new(fresh()),
            rev: 1.into(),
            preset_id: None,
            brand_key: None,
            name: "Lab".into(),
            protocol: Protocol::OpenAiChat,
            endpoint_display: "https://example.invalid/v1/chat/completions".into(),
            enabled: true,
            key_state: ServiceKeyState::Stored {
                fingerprint_redacted: "fixture".into(),
            },
            test_state: ServiceTestState::Untested,
            model_count: 1,
            is_background_utility: false,
            is_image_generation: true,
        };
        let key = Some(Uuid::now_v7());
        let price = ModelPriceEntry {
            provider_id: "lab".into(),
            model_id: "picture".into(),
            currency: CurrencyCode::usd(),
            effective_from: hex_core::TimestampMs::new(10),
            input_micro_usd_per_1m: 100,
            output_micro_usd_per_1m: 300,
            cache_read_micro_usd_per_1m: 50,
            cache_write_micro_usd_per_1m: 200,
        };
        let e = HostServices::default()
            .with_service_vision(&v, "picture", key, Some(20))?
            .with_service_price(&v, key, price.clone(), 20, Some(77))?
            .evidence;
        assert_eq!(e.price(&v, "picture", key, 9), None);
        assert_eq!(e.price(&v, "picture", key, 10), Some(&price));
        assert_eq!(e.image_price(&v, "picture", key, 19), Some(77));
        assert!(e.service_vision(&v, "picture", key, 19));
        let reject = |view: &ServiceView, model: &str, key, at| {
            assert!(!e.service_vision(view, model, key, at));
            assert!(e.price(view, model, key, at).is_none());
            assert!(e.image_price(view, model, key, at).is_none());
        };
        reject(&v, "picture", key, 20);
        reject(&v, "picture", Some(Uuid::now_v7()), 19);
        reject(&v, "other", key, 19);
        for changed in [
            ServiceView {
                id: ServiceId::new(fresh()),
                ..v.clone()
            },
            ServiceView {
                rev: 2.into(),
                ..v.clone()
            },
            ServiceView {
                enabled: false,
                ..v.clone()
            },
            ServiceView {
                protocol: Protocol::OpenAiResponses,
                ..v.clone()
            },
            ServiceView {
                endpoint_display: "https://other.invalid/v1/chat/completions".into(),
                ..v.clone()
            },
        ] {
            reject(&changed, "picture", key, 19);
        }
        Ok(())
    }
}
