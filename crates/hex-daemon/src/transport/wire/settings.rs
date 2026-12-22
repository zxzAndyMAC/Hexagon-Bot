//! Host approvals are removed before queueing, then checked against the writer's snapshot.
use super::*;

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS app_settings(
        singleton INTEGER PRIMARY KEY CHECK(singleton=1), body TEXT NOT NULL)",
    )?;
    let default = AppSettings {
        native_execution_mode: NativeExecutionMode::Tier2LocalLoginDirect,
        ..AppSettings::default()
    };
    db.execute(
        "INSERT OR IGNORE INTO app_settings VALUES(1,?)",
        [json(&default)?],
    )?;
    load(db).map(drop)
}

pub(super) fn load(db: &Connection) -> Result<AppSettings> {
    let mut settings: AppSettings = decode(db.query_row(
        "SELECT body FROM app_settings WHERE singleton=1",
        [],
        |r| r.get(0),
    )?)?;
    settings.native_execution_mode = NativeExecutionMode::Tier2LocalLoginDirect;
    validate(&settings)?;
    Ok(settings)
}

pub(super) fn save(db: &Connection, settings: &AppSettings) -> Result<()> {
    require(
        db.execute(
            "UPDATE app_settings SET body=? WHERE singleton=1",
            [json(settings)?],
        )? == 1,
    )
}

pub(in crate::transport::wire) fn validate(a: &AppSettings) -> Result<()> {
    let g = a.spend_guardrails;
    valid(
        (50..=90).contains(&a.default_auto_compact_threshold_pct)
            && matches!(
                a.preferred_editor.as_deref(),
                None | Some("cursor" | "zed" | "vscode")
            )
            && matches!(
                a.preferred_terminal.as_deref(),
                None | Some("ghostty" | "iterm2" | "terminal")
            )
            && (MIN_TOOL_STEPS_PER_TURN..=MAX_TOOL_STEPS_PER_TURN)
                .contains(&g.max_tool_steps_per_turn),
    )?;
    let mut previous = g.daily_warn_micro_usd.unwrap_or_default().get();
    for cap in [g.daily_hard_cap_micro_usd, g.monthly_hard_cap_micro_usd]
        .into_iter()
        .flatten()
    {
        hex_core::SpendLimitBand::new(previous, cap.get()).map_err(|_| Error::Invalid)?;
        previous = cap.get();
    }
    crate::voice::speech_auth::validate_voice_settings(&a.voice)?;
    crate::voice::speech_auth::validate_speech_output(&a.speech_output)?;
    Ok(())
}

mod commands;
pub(super) use commands::{command, query, sensitive};

mod capabilities_crud;
pub(super) mod manifests;

pub(super) mod avatars;
