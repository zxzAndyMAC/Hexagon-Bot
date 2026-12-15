use super::AssetStore;
use crate::{Error, Result};
use hex_agent::live::TurnCancel;
use hex_core::SecretRedactor;
use hex_protocol::{AppSettings, AvatarSpec, ErrorCode, ModelRoute, SafeU64};

pub const GENERATION_SIZE: &str = "256x256";
pub const GENERATION_PATH: &str = "/images/generations";
const MAX_GENERATED: usize = 5 * 1024 * 1024;

/// P2 resolves the exact service in hex-agent, posts one image at GENERATION_SIZE
/// to GENERATION_PATH and returns encoded bytes. No credentials or URLs cross here.
pub trait ImageGenTransport {
    fn generate(
        &self,
        route: &ModelRoute,
        prompt: &str,
        cancel: &TurnCancel,
        guard: &SecretRedactor,
    ) -> Result<Vec<u8>>;
}
pub struct AvatarPrompt<'a> {
    pub name: &'a str,
    /// Bot SOUL markdown or the group's responsibility summary.
    pub duty: &'a str,
}

fn active(cancel: &TurnCancel) -> Result<()> {
    if cancel.is_cancelled() {
        return Err(Error::Rpc(ErrorCode::UserCancelled));
    }
    Ok(())
}
impl AssetStore {
    pub fn generate_avatar(
        &self,
        settings: &AppSettings,
        subject: AvatarPrompt<'_>,
        transport: &dyn ImageGenTransport,
        cancel: &TurnCancel,
        guard: &SecretRedactor,
        updated_at_ms: SafeU64,
    ) -> Result<AvatarSpec> {
        let route = settings
            .image_generation_route
            .as_ref()
            .ok_or(Error::Rpc(ErrorCode::BackendUnavailable))?;
        active(cancel)?;
        let name = subject.name.trim();
        let duty = subject
            .duty
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty() && !line.starts_with('#'))
            .ok_or(Error::Invalid)?
            .split(['.', '!', '?', '。', '！', '？', '\n', '\r'])
            .next()
            .unwrap_or_default()
            .trim();
        for field in [name, duty, route.service_id.as_str(), &route.model_id] {
            if field.is_empty() || field.chars().any(char::is_control) {
                return Err(Error::Invalid);
            }
            guard
                .inspect(field)
                .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
        }
        let name: String = name.chars().take(48).collect();
        let duty: String = duty.chars().take(80).collect();
        let prompt = format!("Square avatar for {name}. Role: {duty}. No text.");
        guard
            .inspect(&prompt)
            .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
        let response = transport.generate(route, &prompt, cancel, guard);
        active(cancel)?;
        let bytes = response.map_err(|_| Error::Rpc(ErrorCode::BackendUnavailable))?;
        if bytes.is_empty() || bytes.len() > MAX_GENERATED {
            return Err(Error::Invalid);
        }
        let output = self.normalizer.avatar(&bytes, None)?;
        active(cancel)?;
        self.publish_avatar(&output, updated_at_ms)
    }
}
