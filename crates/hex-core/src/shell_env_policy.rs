//! Pure POSIX environment selection. The host owns directory trust, isolated HOME,
//! startup files, handles, and installing this map after clearing the environment.

use std::collections::BTreeMap;

use crate::privacy_shield::is_zero_width_or_bidi;
use crate::{SecretRedactor, is_builtin_high_risk_segment};

/// Inputs come from host policy, never from the command or its environment.
pub struct ShellEnvPolicy<'a> {
    pub trusted_path_dirs: &'a [&'a str],
    pub approved_values: &'a [(&'a str, &'a str)],
    pub approved_docker_host: Option<&'a str>,
    pub redactor: &'a SecretRedactor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoTrustedPath;

impl ShellEnvPolicy<'_> {
    /// A missing PATH can trigger an implicit shell default. Fail before spawn instead.
    pub fn rebuild(
        &self,
        input: &[(&str, &str)],
    ) -> Result<BTreeMap<String, String>, NoTrustedPath> {
        let mut env = BTreeMap::new();
        let mut dirs: Vec<&str> = Vec::new();
        for &(key, value) in input {
            if key == "PATH" {
                for dir in value.split(':') {
                    if self.trusted_path_dirs.contains(&dir)
                        && self.absolute_path(dir, false)
                        && !dirs.contains(&dir)
                    {
                        dirs.push(dir);
                    }
                }
                continue;
            }
            if key == "DOCKER_HOST" {
                if self.approved_docker_host == Some(value) && self.docker_endpoint(value) {
                    env.insert(key.to_owned(), value.to_owned());
                }
                continue;
            }
            if !self.approved_values.contains(&(key, value)) {
                continue;
            }
            let allowed = match key {
                "CARGO_HOME" | "RUSTUP_HOME" | "GOMODCACHE" | "NVM_DIR" | "VOLTA_HOME"
                | "PYENV_ROOT" | "VIRTUAL_ENV" => self.absolute_path(value, false),
                "GOPATH" => {
                    self.clean(value) && value.split(':').all(|dir| self.absolute_path(dir, false))
                }
                "LANG" | "LC_ALL" => {
                    self.clean(value)
                        && value
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
                }
                _ => false,
            };
            if allowed {
                env.insert(key.to_owned(), value.to_owned());
            }
        }
        let path = dirs.join(":");
        if path.is_empty() || self.redactor.inspect(&path).is_err() {
            return Err(NoTrustedPath);
        }
        env.insert("PATH".to_owned(), path);
        Ok(env)
    }

    fn clean(&self, value: &str) -> bool {
        let lower = value.to_ascii_lowercase();
        !value.is_empty()
            && !value.contains(['@', '?', '#', '%', '=', '\\'])
            && !value
                .chars()
                .any(|c| c.is_control() || is_zero_width_or_bidi(c))
            && ![
                "secret",
                "password",
                "passwd",
                "token",
                "api_key",
                "api-key",
                "apikey",
                "credential",
                "bearer",
                "keychain",
                "private_key",
                "access_key",
                "authorization",
            ]
            .iter()
            .any(|&term| lower.contains(term))
            && self.redactor.inspect(value).is_ok()
    }

    fn absolute_path(&self, value: &str, docker_socket: bool) -> bool {
        value.starts_with('/')
            && !value.contains(':')
            && self.clean(value)
            && value[1..].split('/').all(|part| {
                !matches!(part, "" | "." | "..")
                    && (!is_builtin_high_risk_segment(part) || (docker_socket && part == ".docker"))
                    && self.redactor.inspect(part).is_ok()
            })
    }

    fn docker_endpoint(&self, value: &str) -> bool {
        if !self.clean(value) {
            return false;
        }
        if let Some(path) = value.strip_prefix("unix://") {
            return self.absolute_path(path, true);
        }
        let Some((scheme, address)) = value.split_once("://") else {
            return false;
        };
        if !matches!(scheme, "tcp" | "ssh") {
            return false;
        }
        let host = match address.rsplit_once(':') {
            Some((host, port))
                if port.bytes().all(|b| b.is_ascii_digit())
                    && port.parse::<u16>().is_ok_and(|p| p != 0) =>
            {
                host
            }
            None if scheme == "ssh" => address,
            _ => return false,
        };
        host.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && self.redactor.inspect(label).is_ok()
        }) || host
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .is_some_and(|s| s.parse::<core::net::Ipv6Addr>().is_ok())
    }
}
