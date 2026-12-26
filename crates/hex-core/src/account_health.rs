//! Account routing within a context epoch. Bind the selected account once at
//! epoch creation. Only confirmation or a long 429 may replace that binding.
use crate::{BotId, ConsumedHumanApproval, ContentDigest, SessionId, Sha256, ShadowAnchor};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountHealth {
    Healthy,
    SoftWarn { remaining_bps: u16 },
    CooldownUntil { until_ms: u64 },
    Exhausted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccountCandidate<'a> {
    pub account_id: &'a str,
    pub provider: &'a str,
    /// Lower numbers take precedence, matching account_profiles_provider_prio.
    pub priority: i64,
    pub enabled: bool,
    pub health: AccountHealth,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountSwitchDecision<'a> {
    StaySticky,
    RequireUserConfirm {
        est_cache_rebuild_tokens: u64,
        est_cost_microusd: u64,
    },
    FailoverNow {
        target_account_id: &'a str,
        use_shadow_draft: bool,
    },
    AllExhausted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EpochAccount<'a> {
    pub session_id: SessionId,
    pub bot_id: BotId,
    pub epoch_no: u64,
    pub provider: &'a str,
    pub account_id: &'a str,
    pub anchor: ShadowAnchor,
}

impl<'a> EpochAccount<'a> {
    /// The host commits the new epoch only after explicit human confirmation.
    pub fn preview_switch(
        &self,
        target: &str,
        cached_prefix_tokens: u64,
        microusd_per_million: u64,
    ) -> AccountSwitchDecision<'a> {
        if target == self.account_id {
            return AccountSwitchDecision::StaySticky;
        }
        let cost = (u128::from(cached_prefix_tokens) * u128::from(microusd_per_million))
            .div_ceil(1_000_000);
        AccountSwitchDecision::RequireUserConfirm {
            est_cache_rebuild_tokens: cached_prefix_tokens,
            est_cost_microusd: u64::try_from(cost).unwrap_or(u64::MAX),
        }
    }

    /// Bind a one-shot human approval to the preview and the original epoch.
    pub fn switch_action_digest(
        &self,
        target: &AccountCandidate<'_>,
        tokens: u64,
        microusd_per_million: u64,
    ) -> Option<ContentDigest> {
        if !target.enabled
            || target.account_id.is_empty()
            || target.provider.is_empty()
            || target.account_id == self.account_id
        {
            return None;
        }
        let mut h = Sha256::new();
        h.update(b"hex-account-switch-v1\0");
        h.update(self.session_id.as_uuid().as_bytes());
        h.update(self.bot_id.as_uuid().as_bytes());
        for field in [
            self.provider,
            self.account_id,
            target.provider,
            target.account_id,
        ] {
            h.update_len_prefixed(field.as_bytes());
        }
        for n in [
            self.epoch_no,
            self.anchor.source_through_seq,
            self.anchor.workspace_generation,
            tokens,
            microusd_per_million,
        ] {
            h.update(&n.to_be_bytes());
        }
        h.update(self.anchor.approved_plan_fp.as_bytes());
        Some(h.finalize())
    }

    /// A verified switch is a new epoch, never an in-place per-turn rotation.
    pub fn confirm_switch(
        &self,
        target: &AccountCandidate<'a>,
        tokens: u64,
        microusd_per_million: u64,
        approval: ConsumedHumanApproval,
    ) -> Option<Self> {
        let digest = self.switch_action_digest(target, tokens, microusd_per_million)?;
        if approval.subject() != self.bot_id || approval.action_digest() != digest {
            return None;
        }
        Some(Self {
            account_id: target.account_id,
            provider: target.provider,
            epoch_no: self.epoch_no.checked_add(1)?,
            ..*self
        })
    }

    /// A missing health update means keep the current state. Persist cooldown
    /// even if no alternate is available. Ignore responses from an old binding.
    #[must_use]
    pub fn on_response(
        &self,
        responding_account_id: &str,
        status: u16,
        retry_after_ms: Option<u64>,
        now_ms: u64,
        accounts: &[AccountCandidate<'a>],
        shadow: Option<ShadowAnchor>,
    ) -> (AccountSwitchDecision<'a>, Option<AccountHealth>) {
        use AccountSwitchDecision::*;
        let Some(delay) = retry_after_ms
            .filter(|&d| d > 15_000 && status == 429 && responding_account_id == self.account_id)
        else {
            return (StaySticky, None);
        };
        let cooldown = AccountHealth::CooldownUntil {
            until_ms: now_ms.saturating_add(delay),
        };
        let target = accounts
            .iter()
            .filter(|a| {
                a.enabled
                    && !a.account_id.is_empty()
                    && a.account_id != self.account_id
                    && !self.provider.is_empty()
                    && a.provider == self.provider
                    && match a.health {
                        AccountHealth::Healthy => true,
                        AccountHealth::CooldownUntil { until_ms } => now_ms >= until_ms,
                        _ => false,
                    }
            })
            .min_by_key(|a| (a.priority, a.account_id));
        let decision = target.map_or(AllExhausted, |a| FailoverNow {
            target_account_id: a.account_id,
            use_shadow_draft: shadow == Some(self.anchor),
        });
        (decision, Some(cooldown))
    }
}
