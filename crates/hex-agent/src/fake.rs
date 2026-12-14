//! Public, offline demo inputs. Times use the same absolute monotonic clock
//! and the same driver and restricted inference ports as the live adapters.
use super::*;
use hex_core::{BillingScope, CounterBasis, MeasurementSource, QuotaSnapshot, TokenCounts};
use serde_json::json;

impl FakeAgentBackend {
    /// Emit visible chunks, exact synthetic counters, a tool intent and an
    /// optional structured control failure. No tool permission is implied.
    pub fn demo(start_ms: u64, scope: BillingScope, quota_failure: bool) -> Self {
        let mut script = vec![];
        let mut push = |delay, p| script.push((start_ms.saturating_add(delay), p));
        let usage = |n, basis| Payload::Usage {
            counts: TokenCounts {
                input: Some(12),
                cache_read: Some(4),
                cache_read_included_in_input: true,
                output: Some(n),
                ..Default::default()
            },
            source: MeasurementSource::Exact,
            basis,
        };
        push(100, Payload::Delta("answer".into(), "检查".into()));
        push(100, usage(1, CounterBasis::Cumulative));
        push(
            200,
            Payload::Intent {
                call: "example".into(),
                name: "check".into(),
                args: json!({"target":"fixture"}),
            },
        );
        push(600, Payload::Delta("answer".into(), "完成".into()));
        push(600, usage(6, CounterBasis::Final));
        let observed_at = LogicalTime::new(start_ms.saturating_add(600));
        push(
            600,
            Payload::Quota(QuotaSnapshot {
                scope,
                revision: hex_core::Revision::new(observed_at.as_u64()),
                measurement_source: MeasurementSource::Estimated,
                authoritative: false,
                observed_at,
                windows: vec![hex_core::RateLimitWindow {
                    window_id: "preview".into(),
                    duration_secs: Some(18000),
                    used_bps: Some(hex_core::BasisPoints::FULL),
                    remaining_units: None,
                    reset_at: None,
                    observed_at,
                    valid_until: observed_at.saturating_add(60000),
                    enforcement: hex_core::RateLimitEnforcement::SoftWarn,
                }],
            }),
        );
        if quota_failure {
            script.extend(Self::quota_429(start_ms.saturating_add(700)).script);
        } else {
            push(700, Payload::Terminal(Stop::Completed));
        }
        Self {
            script,
            open_error: None,
        }
    }
}

impl RestrictedInference for FakeAgentBackend {
    fn infer(&mut self, request: Value, limit: usize, deadline_ms: u64) -> Result<String> {
        if let Some(e) = self.open_error {
            return Err(e);
        }
        if deadline_ms == 0 {
            return Err(AgentError::Timeout);
        }
        let reply=if let Some(slots)=request["ready_slots"].as_array(){
            if slots.is_empty(){return Err(AgentError::Unavailable);}
            json!({"version":1,"name":"Review","color":"#345678","members":[{
                "name":"Reviewer","role":"review","soul":"Check the evidence before summarizing.",
                "slots":slots,"after":[]}],"completion":"verified","first":"Reviewer","visibility":"private","cost_hint":"offline"})
        }else{
            let evidence=request["evidence"].as_object().ok_or(AgentError::InvalidFrame)?;
            let mut items=vec![];
            for e in evidence.values(){
                if e["role"]=="ExplicitUser"{
                    items.push(json!({"kind":"Preference","scope":request["scope"],"claim":e["fact"],"conditions":"user instruction","evidence_refs":[e["id"]]}));
                }else if e["role"]=="VerifiedFix" && let Some(f)=evidence.values().find(|f|f["role"]=="Failure" && f["task"]==e["task"] && f["id"].as_u64()<e["id"].as_u64()){
                    items.push(json!({"kind":"Pitfall","scope":request["scope"],"claim":e["fact"],"conditions":f["fact"],"evidence_refs":[f["id"],e["id"]]}));
                }
            }
            Value::Array(items)
        }.to_string();
        if reply.len() > limit {
            return Err(AgentError::TooLarge);
        }
        Ok(reply)
    }
}
