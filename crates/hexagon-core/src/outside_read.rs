//! 项目外读取（ADR 0103，2026-10-26 负责人裁决）：Agent 的文件工具与终端沙箱可只读访问
//! 仓根外的绝对路径；写、删、移动与命令工作目录仍限项目。
//!
//! 应用级开关「允许 Agent 读取项目外的文件」落 `~/.hexagon/outside-read.json`，缺省=开
//! （负责人裁决默认开）；文件损坏按关处理——判定面 fail-closed，坏文件不应静默放开全盘。
//! 被否决：按项目授权读目录（逐路径碰壁）、复制成项目内快照（与原文件分叉）。
//!
//! 全盘敏感黑名单与仓内凭据名规则叠加，同一份名单同时进文件工具判定（[`denied`]）与
//! Seatbelt 规则（`sandbox.rs`）。代价模型：误拦花一次人工（负责人自己打开或复制），
//! 漏拦是一次未审的密钥/隐私泄露进持久上下文——实现偏向拦。

use std::path::{Path, PathBuf};

/// 拒读的子树或文件（写成家目录相对形态，比较不分大小写——macOS 默认卷不分大小写）。
/// 按「路径段序列出现在任意位置」判，不锚定 `$HOME`：2026-10-26 评审实测
/// `/System/Volumes/Data/Users/x/.ssh`（firmlink，realpath 不折回）、本地快照挂载、
/// 其他用户家目录都能绕过前缀比较。代价是项目外任何叫 `.ssh` 的目录也拒——偏向拦。
/// 新增条目须同改 ADR 0103 与 glossary「项目外读取」。
pub(crate) const HOME_DENY: &[&str] = &[
    ".ssh",
    ".aws",
    ".gnupg",
    ".kube",
    ".docker/config.json",
    ".npmrc",
    ".netrc",
    ".pypirc",
    ".git-credentials",
    ".config/gh",
    ".config/gcloud",
    ".azure",
    ".password-store",
    ".local/share/keyrings",
    ".mozilla",
    ".config/google-chrome",
    ".config/chromium",
    // 2026-10-26 评审补：常见 CLI / 编辑器凭据与令牌落点。
    ".codex",
    ".claude",
    ".cargo/credentials",
    ".cargo/credentials.toml",
    ".config/github-copilot",
    ".config/op",
    ".config/hub",
    ".config/rclone",
    ".vault-token",
    ".terraform.d",
    ".yarnrc.yml",
    ".gradle/gradle.properties",
    ".s3cfg",
    "Library/Application Support/Slack",
    "Library/Application Support/discord",
    "Library/Application Support/Code/User/globalStorage",
    // Hexagon 自己的全局配置（MCP 清单、供应商、技能静音、本开关）。
    ".hexagon",
    "Library/Keychains",
    "Library/Cookies",
    "Library/Messages",
    "Library/Mail",
    "Library/Safari",
    "Library/Containers/com.apple.Safari",
    "Library/Containers/com.apple.mail",
    "Library/Application Support/Google/Chrome",
    "Library/Application Support/Firefox",
    "Library/Application Support/BraveSoftware",
    "Library/Application Support/Microsoft Edge",
    "Library/Application Support/Arc",
    "Library/Application Support/1Password",
    "Library/Group Containers/2BUA8C4S2C.com.1password",
    "Library/Application Support/Bitwarden",
    "Library/Application Support/com.apple.TCC",
    // 本应用的数据目录（最近项目等）。
    "Library/Application Support/dev.hexagon.bot",
];

/// 家目录之外拒读的系统子树（规范化后的真实路径）。多段条目同样按段序列任意位置判；
/// 单段条目（`/root`）锚定根，另认 firmlink 前缀 [`DATA_VOLUME`]。
pub(crate) const SYSTEM_DENY: &[&str] = &[
    "/Library/Keychains",
    "/private/var/db",
    "/private/var/root",
    "/private/etc/master.passwd",
    "/private/etc/sudoers",
    "/etc/shadow",
    "/root",
];

/// macOS 数据卷的 firmlink 根：`/System/Volumes/Data/X` 与 `/X` 是同一文件，canonicalize 不折回。
pub(crate) const DATA_VOLUME: &str = "/System/Volumes/Data";

/// 文件名规则：凭据文件名（`credentials` / `.credentials` 及常见数据扩展名）与点开头的
/// shell / REPL 历史（`.zsh_history`、`.python_history`…，常夹带令牌）。
/// 只认数据扩展名不认前缀：`botocore/credentials.py`、`google/auth/credentials.py`
/// 是终端命令要加载的库源码，前缀拒会把 Python 工具链整个打坏。Seatbelt 侧同一口径。
fn denied_name(name: &str) -> bool {
    let bare = name.strip_prefix('.').unwrap_or(name);
    let cred = bare == "credentials"
        || bare
            .strip_prefix("credentials.")
            .is_some_and(|ext| CRED_EXTS.contains(&ext));
    cred || (name.starts_with('.') && name.ends_with("_history"))
}

/// [`denied_name`] 认的凭据扩展名（小写）。
pub(crate) const CRED_EXTS: &[&str] = &[
    "json", "toml", "ini", "yaml", "yml", "txt", "csv", "db", "xml", "conf", "cfg",
];

/// 开关文件；`HEXAGON_OUTSIDE_READ_PATH` 覆盖（同 mcp/skills 的全局文件约定）。
fn settings_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("HEXAGON_OUTSIDE_READ_PATH") {
        return Some(PathBuf::from(p));
    }
    std::env::var_os("HOME").map(|h| Path::new(&h).join(".hexagon/outside-read.json"))
}

/// 读指定开关文件：缺失=开（负责人默认）；无法解析=关（fail-closed）。
pub(crate) fn enabled_at(path: &Path) -> bool {
    match std::fs::read_to_string(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
        Err(_) => false,
        Ok(text) => serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|v| v["enabled"].as_bool())
            .unwrap_or(false),
    }
}

pub(crate) fn set_enabled_at(path: &Path, enabled: bool) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::json!({ "enabled": enabled }).to_string())?;
    std::fs::rename(tmp, path)
}

#[cfg(test)]
thread_local! {
    /// 单测缺省关：既有「拒绝越出仓根」断言不随开发机上的全局文件漂移。
    static TEST_ENABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// 测试接缝：本线程内临时打开/关闭开关，guard 析构复原。
#[cfg(test)]
pub(crate) fn test_override(on: bool) -> impl Drop {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_ENABLED.with(|c| c.set(self.0));
        }
    }
    let prev = TEST_ENABLED.with(|c| c.replace(on));
    Reset(prev)
}

/// 当前是否允许项目外读取。无 HOME 时按关处理。
pub fn enabled() -> bool {
    #[cfg(test)]
    {
        TEST_ENABLED.with(|c| c.get())
    }
    #[cfg(not(test))]
    {
        settings_path().is_some_and(|p| enabled_at(&p))
    }
}

/// 设置页写开关（应用级，非项目级）。
pub fn set_enabled(enabled: bool) -> std::io::Result<()> {
    let Some(path) = settings_path() else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "HOME is not set",
        ));
    };
    set_enabled_at(&path, enabled)
}

fn lower(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/").to_lowercase()
}

/// 前缀按路径段比较：`~/.sshfoo` 不算 `~/.ssh` 子树。
fn under(path: &str, prefix: &str) -> bool {
    path == prefix
        || path
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// `rel`（无首尾 `/`）作为完整路径段序列出现在 `path` 任意位置。
fn has_segments(path: &str, rel: &str) -> bool {
    let needle = format!("/{rel}");
    path.match_indices(&needle).any(|(i, _)| {
        let rest = &path[i + needle.len()..];
        rest.is_empty() || rest.starts_with('/')
    })
}

/// 全盘黑名单判定（纯函数，`path` 须是已规范化的绝对路径）。
/// 另拒任何路径段为 `.hexagon` 的位置：其他 Hexagon 项目的宿主状态（轨迹、控制文件）
/// 不因读放开而变成本项目 Agent 的读面——本项目自己的 `.hexagon/` 走仓内规则，不经此处。
/// `home` 只留作接口（锚定比较已改为任意位置，见 [`HOME_DENY`]）。
pub(crate) fn denied(path: &Path, _home: Option<&Path>) -> bool {
    let p = lower(path);
    if p.split('/')
        .any(|seg| seg == ".hexagon" || denied_name(seg))
    {
        return true;
    }
    let data = DATA_VOLUME.to_lowercase();
    let stripped = p
        .strip_prefix(&data)
        .filter(|r| r.starts_with('/'))
        .unwrap_or(&p);
    if SYSTEM_DENY.iter().any(|s| {
        let s = s.to_lowercase();
        let rel = s.trim_start_matches('/');
        if rel.contains('/') {
            has_segments(&p, rel)
        } else {
            under(stripped, &s)
        }
    }) {
        return true;
    }
    HOME_DENY
        .iter()
        .any(|rel| has_segments(&p, &rel.to_lowercase()))
}

/// 进程 HOME 的规范化路径（`/Users/x` 与经符号链接的形态都比得上）。
pub(crate) fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| {
        let h = PathBuf::from(h);
        h.canonicalize().unwrap_or(h)
    })
}

/// `~/x` 展开为家目录下的绝对路径；其他输入原样返回。
pub(crate) fn expand_tilde(p: &str) -> PathBuf {
    match (p.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(h)) => Path::new(&h).join(rest),
        _ if p == "~" => std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(p)),
        _ => PathBuf::from(p),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn missing_file_defaults_on_and_garbage_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("outside-read.json");
        assert!(enabled_at(&path), "负责人裁决：缺省开");
        std::fs::write(&path, "{not json").unwrap();
        assert!(!enabled_at(&path), "坏文件不得静默放开全盘");
        set_enabled_at(&path, false).unwrap();
        assert!(!enabled_at(&path));
        set_enabled_at(&path, true).unwrap();
        assert!(enabled_at(&path));
    }

    #[test]
    fn denies_known_secret_stores_and_allows_ordinary_documents() {
        let home = Path::new("/Users/me");
        for p in [
            "/Users/me/.ssh/id_ed25519",
            "/Users/me/.SSH/config",
            "/Users/me/.aws/credentials",
            "/Users/me/.docker/config.json",
            "/Users/me/Library/Keychains/login.keychain-db",
            "/Users/me/Library/Application Support/Google/Chrome/Default/Cookies",
            "/Users/me/.hexagon/mcp.json",
            "/Users/me/work/other/.hexagon/trace.db",
            "/private/var/db/sudo",
        ] {
            assert!(denied(Path::new(p), Some(home)), "{p} must be denied");
        }
        for p in [
            "/Users/me/Documents/spec.pdf",
            "/Users/me/.sshfoo/notes.md",
            "/Users/me/.docker/daemon.json",
            "/Users/me/work/other/README.md",
            "/tmp/report.txt",
        ] {
            assert!(!denied(Path::new(p), Some(home)), "{p} must stay readable");
        }
    }

    /// 2026-10-26 评审 CRITICAL：前缀锚定 `$HOME` 时，firmlink 别名、快照挂载、
    /// 其他用户家目录都能读到 `.ssh`。修复即文档——这些别名必须同样被拒。
    #[test]
    fn alias_paths_to_secret_stores_are_denied() {
        let home = Path::new("/Users/me");
        for p in [
            "/System/Volumes/Data/Users/me/.ssh/id_ed25519",
            "/system/volumes/data/users/me/.aws/credentials",
            "/Volumes/com.apple.TimeMachine.localsnapshots/Backups.backupdb/m/2026/Data/Users/me/.ssh/id_rsa",
            "/Users/other/.ssh/id_rsa",
            "/System/Volumes/Data/Library/Keychains/System.keychain",
            "/System/Volumes/Data/root/.profile",
            "/System/Volumes/Data/private/var/db/sudo",
        ] {
            assert!(denied(Path::new(p), Some(home)), "{p} must be denied");
        }
    }

    #[test]
    fn credential_and_history_file_names_are_denied_but_library_sources_are_not() {
        let home = Path::new("/Users/me");
        for p in [
            "/opt/app/credentials",
            "/tmp/x/.credentials.json",
            "/srv/conf/Credentials.TOML",
            "/Users/me/.zsh_history",
            "/Users/me/.python_history",
        ] {
            assert!(denied(Path::new(p), Some(home)), "{p} must be denied");
        }
        for p in [
            "/opt/homebrew/lib/python3.12/site-packages/botocore/credentials.py",
            "/Users/me/Documents/credentials-howto.md",
            "/Users/me/notes/shell_history_notes.md",
            "/root-backup/readme.txt",
        ] {
            assert!(!denied(Path::new(p), Some(home)), "{p} must stay readable");
        }
    }

    proptest! {
        /// D12：黑名单子树下的任意后代都被拒（大小写变体同样拒）——名单是子树，
        /// 不是只拦根目录本身。
        #[test]
        fn every_descendant_of_a_denied_root_is_denied(
            idx in 0..HOME_DENY.len(),
            tail in proptest::collection::vec("[A-Za-z0-9._-]{1,12}", 0..4),
            upper in any::<bool>(),
        ) {
            let home = Path::new("/Users/me");
            let mut rel = HOME_DENY[idx].to_string();
            if upper { rel = rel.to_uppercase(); }
            let mut p = home.join(rel);
            for t in &tail { p.push(t); }
            prop_assert!(denied(&p, Some(home)));
        }

        /// D12：黑名单条目出现在任意前缀之下都拒（firmlink、快照、他人家目录）。
        #[test]
        fn denied_entry_under_any_prefix_is_denied(
            idx in 0..HOME_DENY.len(),
            prefix in proptest::collection::vec("[A-Za-z0-9._ -]{1,12}", 0..4),
            tail in proptest::collection::vec("[A-Za-z0-9._-]{1,12}", 0..3),
        ) {
            let mut p = std::path::PathBuf::from("/");
            for s in &prefix { p.push(s); }
            p.push(HOME_DENY[idx]);
            for t in &tail { p.push(t); }
            prop_assert!(denied(&p, None));
        }

        /// D12：判定按路径段——与黑名单根仅共享字符前缀的兄弟路径不被误伤。
        #[test]
        fn sibling_with_shared_prefix_is_not_denied(
            idx in 0..HOME_DENY.len(),
            suffix in "[a-z0-9]{1,6}",
        ) {
            let home = Path::new("/Users/me");
            let root = HOME_DENY[idx];
            prop_assume!(!root.contains('/'));
            let p = home.join(format!("{root}{suffix}")).join("file.txt");
            prop_assert!(!denied(&p, Some(home)));
        }
    }
}
