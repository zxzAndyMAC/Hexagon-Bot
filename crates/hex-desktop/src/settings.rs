use crate::{Desktop, Result, denied};
use hex_protocol::{
    AppSettings, AppSettingsPatch, AutonomyTier, MAX_TOOL_STEPS_PER_TURN, MIN_TOOL_STEPS_PER_TURN,
    NativeExecutionMode, OptionalStringPatch, SafeU64,
};
use std::sync::atomic::Ordering;

pub fn editor(key: &str) -> Option<&'static str> {
    match key {
        "cursor" => Some("com.todesktop.230313mzl4w4u92"),
        "zed" => Some("dev.zed.Zed"),
        "vscode" => Some("com.microsoft.VSCode"),
        _ => None,
    }
}
pub fn terminal(key: &str) -> Option<&'static str> {
    match key {
        "ghostty" => Some("com.mitchellh.ghostty"),
        "iterm2" => Some("com.googlecode.iterm2"),
        "terminal" => Some("com.apple.Terminal"),
        _ => None,
    }
}
pub fn valid(s: &AppSettings) -> bool {
    (50..=90).contains(&s.default_auto_compact_threshold_pct)
        && (MIN_TOOL_STEPS_PER_TURN..=MAX_TOOL_STEPS_PER_TURN)
            .contains(&s.spend_guardrails.max_tool_steps_per_turn)
        && s.preferred_editor
            .as_deref()
            .is_none_or(|key| editor(key).is_some())
        && s.preferred_terminal
            .as_deref()
            .is_none_or(|key| terminal(key).is_some())
        && crate::bridge::valid_voice_settings(&s.voice)
}

fn raised(old: Option<SafeU64>, new: Option<SafeU64>) -> bool {
    old.is_some_and(|v| new.is_none_or(|n| n > v))
}

pub fn sensitive(s: &AppSettings, p: &AppSettingsPatch) -> bool {
    let old = s.spend_guardrails;
    p.default_autonomy_tier
        .is_some_and(|v| v >= AutonomyTier::L2 && v > s.default_autonomy_tier)
        || (s.require_hook_sha256_verification && p.require_hook_sha256_verification == Some(false))
        || (s.anti_poisoning_guard_enabled && p.anti_poisoning_guard_enabled == Some(false))
        || (s.native_execution_mode == NativeExecutionMode::Tier1ZeroNetRelay
            && p.native_execution_mode == Some(NativeExecutionMode::Tier2LocalLoginDirect))
        || p.spend_guardrails.is_some_and(|new| {
            raised(old.daily_hard_cap_micro_usd, new.daily_hard_cap_micro_usd)
                || raised(
                    old.monthly_hard_cap_micro_usd,
                    new.monthly_hard_cap_micro_usd,
                )
                || new.max_tool_steps_per_turn > old.max_tool_steps_per_turn
                || old.group_loop_breaker_enabled && !new.group_loop_breaker_enabled
        })
}

// SpendGuardrails is a replacement as a whole. A missing outer patch preserves both caps.
pub fn patched(mut s: AppSettings, p: &AppSettingsPatch) -> AppSettings {
    macro_rules! apply { ($($k:ident),*) => {$(if let Some(v)=p.$k{s.$k=v;})*};}
    apply!(
        default_autonomy_tier,
        apfs_external_cache_enabled,
        require_hook_sha256_verification,
        anti_poisoning_guard_enabled,
        update_check_cadence,
        low_battery_guard_enabled,
        completion_sound_enabled,
        default_auto_compact_threshold_pct,
        send_shortcut_mode,
        spend_guardrails,
        close_to_tray,
        launch_at_login,
        native_execution_mode
    );
    for (field, change) in [
        (&mut s.preferred_editor, &p.preferred_editor),
        (&mut s.preferred_terminal, &p.preferred_terminal),
    ] {
        match change {
            None => {}
            Some(OptionalStringPatch::Set { value }) => *field = Some(value.clone()),
            Some(OptionalStringPatch::Clear) => *field = None,
        }
    }
    if let Some(voice) = &p.voice {
        s.voice = voice.clone();
    }
    s
}

pub fn apply(state: &Desktop, s: &AppSettings) {
    state.tray.close.store(s.close_to_tray, Ordering::Release);
    state
        .notifications
        .sound
        .store(s.completion_sound_enabled, Ordering::Release);
}

pub async fn login(value: bool) -> Result<()> {
    #[cfg(target_os = "macos")]
    if tauri::async_runtime::spawn_blocking(move || crate::permissions::login(value))
        .await
        .unwrap_or(false)
    {
        return Ok(());
    }
    let mut err = denied();
    err.code = hex_protocol::ErrorCode::BackendUnavailable;
    err.message = crate::native::text::current().login_failed().into();
    Err(err)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tier_and_protection_escalations_compare_to_current_values() {
        let mut s = AppSettings::default();
        for (tier, needs) in [(AutonomyTier::L1, false), (AutonomyTier::L2, true)] {
            let patch = AppSettingsPatch {
                default_autonomy_tier: Some(tier),
                ..Default::default()
            };
            assert_eq!(sensitive(&s, &patch), needs);
            s = patched(s, &patch);
            assert!(!sensitive(&s, &patch));
        }
        for p in [
            AppSettingsPatch {
                require_hook_sha256_verification: Some(false),
                ..Default::default()
            },
            AppSettingsPatch {
                anti_poisoning_guard_enabled: Some(false),
                ..Default::default()
            },
        ] {
            assert!(sensitive(&s, &p));
            s = patched(s, &p);
            assert!(!sensitive(&s, &p));
        }
    }

    #[test]
    fn guardrails_are_an_optional_whole_replacement() {
        let mut s = AppSettings::default();
        s.spend_guardrails.daily_hard_cap_micro_usd = Some(10.into());
        s.spend_guardrails.monthly_hard_cap_micro_usd = Some(20.into());
        let mut p = AppSettingsPatch {
            close_to_tray: Some(false),
            ..Default::default()
        };
        assert!(!sensitive(&s, &p));
        assert_eq!(patched(s.clone(), &p).spend_guardrails, s.spend_guardrails);
        for (daily, monthly, steps, breaker, needs) in [
            (None, Some(20), 32, true, true),
            (Some(10), None, 32, true, true),
            (Some(10), Some(20), 32, true, false),
            (Some(9), Some(19), 1, true, false),
            (Some(11), Some(19), 32, true, true),
            (Some(8), Some(21), 1, true, true),
            (Some(9), Some(20), 33, true, true),
            (Some(9), Some(19), 31, false, true),
        ] {
            p.spend_guardrails = Some(hex_protocol::SpendGuardrails {
                daily_hard_cap_micro_usd: daily.map(|v: u32| v.into()),
                monthly_hard_cap_micro_usd: monthly.map(|v: u32| v.into()),
                max_tool_steps_per_turn: steps,
                group_loop_breaker_enabled: breaker,
                ..Default::default()
            });
            assert_eq!(sensitive(&s, &p), needs);
        }
        for n in [0, 1, 200, 201] {
            s.spend_guardrails.max_tool_steps_per_turn = n;
            assert_eq!(valid(&s), n == 1 || n == 200);
        }
    }
    #[test]
    fn preferences_are_category_specific_and_clear_is_explicit() {
        let mut s = AppSettings {
            preferred_editor: Some("cursor".into()),
            preferred_terminal: Some("terminal".into()),
            ..Default::default()
        };
        let mut p = AppSettingsPatch::default();
        assert_eq!(patched(s.clone(), &p), s);
        p.preferred_editor = Some(OptionalStringPatch::Clear);
        s = patched(s, &p);
        assert!(s.preferred_editor.is_none());
        for v in [
            "vscode",
            "zed",
            "cursor",
            "terminal",
            "ghostty",
            "iterm2",
            "/bin/sh",
            "file:///x",
            "Cursor",
        ] {
            p.preferred_editor = Some(OptionalStringPatch::Set { value: v.into() });
            assert_eq!(
                valid(&patched(s.clone(), &p)),
                matches!(v, "cursor" | "zed" | "vscode")
            );
            assert_eq!(
                terminal(v).is_some(),
                matches!(v, "terminal" | "ghostty" | "iterm2")
            );
        }
    }

    #[test]
    fn native_execution_mode_escalation_is_sensitive_and_downgrade_is_frictionless() {
        let tier1 = AppSettings::default();
        assert_eq!(
            tier1.native_execution_mode,
            NativeExecutionMode::Tier1ZeroNetRelay
        );

        let escalate = AppSettingsPatch {
            native_execution_mode: Some(NativeExecutionMode::Tier2LocalLoginDirect),
            ..Default::default()
        };
        let stay_tier1 = AppSettingsPatch {
            native_execution_mode: Some(NativeExecutionMode::Tier1ZeroNetRelay),
            ..Default::default()
        };
        let untouched = AppSettingsPatch::default();

        assert!(sensitive(&tier1, &escalate));
        assert!(!sensitive(&tier1, &stay_tier1));
        assert!(!sensitive(&tier1, &untouched));

        let tier2 = patched(tier1.clone(), &escalate);
        assert_eq!(
            tier2.native_execution_mode,
            NativeExecutionMode::Tier2LocalLoginDirect
        );
        assert_eq!(
            patched(tier2.clone(), &untouched).native_execution_mode,
            NativeExecutionMode::Tier2LocalLoginDirect
        );

        // Unchanged Tier2 -> Tier2, None, and downgrade Tier2 -> Tier1 are non-sensitive.
        assert!(!sensitive(&tier2, &escalate));
        assert!(!sensitive(&tier2, &untouched));
        assert!(!sensitive(&tier2, &stay_tier1));

        let downgraded = patched(tier2, &stay_tier1);
        assert_eq!(
            downgraded.native_execution_mode,
            NativeExecutionMode::Tier1ZeroNetRelay
        );
    }
}
