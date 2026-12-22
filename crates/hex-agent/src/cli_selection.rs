//! Optional selection arguments only. This does not enable new native drivers.
//! The host independently verifies the executable and supplies a matching trusted
//! capability record. Parser profiles and version thresholds are never evidence.
use crate::{AgentError::Denied, EffortLevel, Result, live::valid_id};
use hex_core::{ContentDigest, SecretRedactor};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Product {
    Codex,
    Claude,
    Gemini,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Target<'a> {
    pub product: Product,
    pub version: &'a str,
    pub binary: ContentDigest,
    pub model: &'a str,
}

/// One host-attested --model and effort allowlist for an exact binary and model.
/// Do not construct from a caller's submitted settings or a CLI parser version.
pub struct Evidence<'a> {
    pub target: Target<'a>,
    pub levels: &'a [EffortLevel],
}

pub(crate) fn valid_version(version: &str) -> bool {
    version != "0.0.0"
        && version.split('.').count() == 3
        && version
            .split('.')
            .all(|s| s.parse::<u32>().is_ok_and(|n| n.to_string() == s))
}

pub fn selection_args(
    target: Target<'_>,
    requested: Option<EffortLevel>,
    evidence: Option<&Evidence<'_>>,
) -> Result<Vec<String>> {
    let proof = evidence.ok_or(Denied)?;
    if proof.target != target
        || target.binary.as_bytes() == &[0; 32]
        || !valid_version(target.version)
        || !valid_id(target.model)
        || SecretRedactor::new().inspect(target.model).is_err()
    {
        return Err(Denied);
    }
    let mut args = Vec::new();
    if target.model != "default" {
        args.extend([String::from("--model"), target.model.into()]);
    }
    if let Some(level) = requested {
        if !proof.levels.contains(&level) {
            return Err(Denied);
        }
        let name = level.name();
        match target.product {
            Product::Codex => args.extend([
                "--config".into(),
                format!("model_reasoning_effort=\"{name}\""),
            ]),
            Product::Claude if level != EffortLevel::Minimal => {
                args.extend(["--effort".into(), name.into()])
            }
            // Gemini CLI documents --model but no independent effort switch.
            _ => return Err(Denied),
        }
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use EffortLevel::*;
    use Product::*;
    #[test]
    fn d58_default_args() -> Result<()> {
        for product in [Codex, Claude] {
            let target = Target {
                product,
                version: "1.2.3",
                binary: hex_core::sha256(b"fixture"),
                model: "default",
            };
            let proof = Evidence {
                target,
                levels: &[Minimal, Max],
            };
            assert!(selection_args(target, None, Some(&proof))?.is_empty());
            let args = selection_args(target, Some(Max), Some(&proof))?;
            if product == Claude {
                assert_eq!(args, ["--effort", "max"]);
                let named = Target {
                    model: "opus",
                    ..target
                };
                let named_proof = Evidence {
                    target: named,
                    levels: proof.levels,
                };
                assert_eq!(
                    selection_args(named, Some(Max), Some(&named_proof))?,
                    ["--model", "opus", "--effort", "max"]
                );
                assert!(selection_args(target, Some(Minimal), Some(&proof)).is_err());
            } else {
                assert_eq!(args, ["--config", r#"model_reasoning_effort="max""#]);
            }
        }
        Ok(())
    }
    #[test]
    fn synthetic_pinned_records_only() -> Result<()> {
        let target = Target {
            product: Codex,
            version: "9.8.7",
            binary: hex_core::sha256(b"fixture"),
            model: "demo-1",
        };
        let proof = Evidence {
            target,
            levels: &[High],
        };
        assert_eq!(
            selection_args(target, Some(High), Some(&proof))?,
            [
                "--model",
                "demo-1",
                "--config",
                "model_reasoning_effort=\"high\""
            ]
        );
        assert!(selection_args(target, Some(Low), Some(&proof)).is_err());
        assert!(selection_args(target, None, None).is_err());
        for changed in [
            Target {
                product: Claude,
                ..target
            },
            Target {
                model: "demo-2",
                ..target
            },
            Target {
                binary: hex_core::sha256(b"different"),
                ..target
            },
            Target {
                version: "9.8.8",
                ..target
            },
        ] {
            assert!(selection_args(changed, Some(High), Some(&proof)).is_err());
        }
        for bad in [
            Target {
                version: "v1",
                ..target
            },
            Target {
                version: "9.*",
                ..target
            },
            Target {
                model: "--danger",
                ..target
            },
            Target {
                model: "demo --danger",
                ..target
            },
        ] {
            assert!(
                selection_args(
                    bad,
                    None,
                    Some(&Evidence {
                        target: bad,
                        levels: &[]
                    })
                )
                .is_err()
            );
        }
        let claude = Target {
            product: Claude,
            ..target
        };
        assert_eq!(
            selection_args(
                claude,
                Some(High),
                Some(&Evidence {
                    target: claude,
                    levels: &[High]
                })
            )?,
            ["--model", "demo-1", "--effort", "high"]
        );
        let gemini = Target {
            product: Gemini,
            ..target
        };
        let evidence = Evidence {
            target: gemini,
            levels: &[High],
        };
        assert_eq!(
            selection_args(gemini, None, Some(&evidence))?,
            ["--model", "demo-1"]
        );
        assert!(selection_args(gemini, Some(High), Some(&evidence)).is_err());
        Ok(())
    }
}
