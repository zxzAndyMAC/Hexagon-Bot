//! 按风险类的 OS 沙箱（agent-senses 票 06 / ADR 0058-4）。
//!
//! 出处与代价模型：
//! - **双后端**：macOS `sandbox-exec`（seatbelt profile）、Linux `bwrap`。
//!   reliability 02 / Q3: missing or inexpressible isolation stops execution.
//!   False negative costs a manual intervention; false positive costs an unaudited
//!   side effect. Never fall back to an unsandboxed command.
//! - **seatbelt 的诚实边界**（ADR 0058-4）：macOS 沙箱网络是开关式
//!   （`(allow network*)`），没有 per-domain 粒度——域名级出网裁决永远
//!   在应用层 `permissions.rs` 做，OS 沙箱只是额外围笼。bash 的 `net`
//!   入参是唯一开关：默认关网，Agent 声明 `net:true` 才带网，且该声明
//!   进必问卡 raw_input 给负责人看。
//! - **终端漏斗**：终端命令的 `Command::new` 唯一出口是
//!   `sessions::sh_command(dir, spec)`——wrap 在里面发生，grep 可证。
//!   kill 辅助里的 `sh -c kill` 是宿主侧工具进程，不经漏斗（本就不该
//!   被沙箱）。reliability 05 的子代理 MCP 另由 Conn::spawn_with 调同一
//!   wrap_command，禁止写入/联网，不复用父 MCP 会话。
//! - owned_globs 仅支持精确字面路径或 directory/**；无法精确表达
//!   的通配和符号链接前缀停止执行，不扩大授权。

// reliability 10: group killing alone misses setsid/double-fork descendants.
// Darwin SDK syscall.h: setpgid=82, setsid=147, posix_spawn=244. The latter
// can set a session in-kernel without executing syscall147 (XNU kern_exec.c).
// ENOSYS makes supported runtimes use fork/exec; those without a fallback fail
// explicitly rather than launching an uncontained service. Never drop these
// restrictions just to make a launcher work. Ordinary fork/exec remains allowed.
#[cfg(target_os = "macos")]
pub(crate) const PROCESS_GROUP_RULES: &str = "(deny syscall-unix (syscall-number 82) (syscall-number 147))\n(deny syscall-unix (syscall-number 244) (with errno 78))";

// Node >=18.19 supports --import, including data URLs. A host-owned preload
// needs no writable bootstrap file or extra filesystem grant. Scoped commands
// pass None: never reintroduce an inherited injection variable after env_clear.
#[cfg(target_os = "macos")]
pub(crate) fn node_options(existing: Option<&std::ffi::OsStr>) -> std::ffi::OsString {
    use base64::Engine;
    static PRELOAD: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let preload = PRELOAD.get_or_init(|| {
        format!(
            "--import=data:text/javascript;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(include_str!("node_fork.mjs"))
        )
    });
    let mut options = std::ffi::OsString::from(preload);
    if let Some(existing) = existing.filter(|s| !s.is_empty()) {
        options.push(" ");
        options.push(existing);
    }
    options
}

#[cfg(target_os = "macos")]
mod firefox;

use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::Command;

/// 一次执行要套的沙箱规格（由 `spec_for` 生成，`sessions` 消费）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SandboxSpec {
    /// macOS seatbelt profile 文本（sandbox-exec -p）。
    Seatbelt(String),
    /// bwrap 参数向量（`--` 之前的部分）。
    Bwrap(Vec<String>),
    /// No usable backend or the requested scope cannot be enforced: execution denied.
    Unavailable,
}

/// IPC 三态（TopBar 徽章）：mode = seatbelt|bwrap|none。
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct SandboxStatus {
    pub mode: String,
    pub available: bool,
    pub note: String,
}

/// 状态探测（结果缓存：可用性在进程生命周期内视为不变）。
pub fn status() -> SandboxStatus {
    use std::sync::OnceLock;
    static S: OnceLock<SandboxStatus> = OnceLock::new();
    S.get_or_init(detect_status).clone()
}

fn detect_status() -> SandboxStatus {
    if cfg!(target_os = "macos") {
        if Path::new("/usr/bin/sandbox-exec").exists() {
            return SandboxStatus {
                mode: "seatbelt".into(),
                available: true,
                note: "writes confined to effective scope; protected paths denied; network gated per call".into(),
            };
        }
        return SandboxStatus {
            mode: "none".into(),
            available: false,
            note: "sandbox-exec missing — terminal execution blocked".into(),
        };
    }
    if cfg!(target_os = "linux") {
        let ok = Command::new("bwrap")
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        return if ok {
            SandboxStatus {
                mode: "bwrap".into(),
                // reliability 03 / Q3: root read-only binds still expose secrets.
                // Stop until this backend enforces the same sensitive-read policy.
                available: false,
                note: "bwrap detected, but sensitive-read isolation is not enforceable by the current backend; terminal execution blocked".into(),
            }
        } else {
            SandboxStatus {
                mode: "none".into(),
                available: false,
                note: "bwrap not found — terminal execution blocked".into(),
            }
        };
    }
    SandboxStatus {
        mode: "none".into(),
        available: false,
        note: "no sandbox backend on this platform".into(),
    }
}

/// 为一次执行生成沙箱规格。`net` = 本条命令的出网开关（bash `net`
/// 入参）；非空 owned_globs 收窄可写范围，不能叠加在整仓授权上。
pub fn spec_for(repo_root: &Path, owned_globs: &[String], net: bool) -> SandboxSpec {
    scoped_spec(repo_root, owned_globs, net, false)
}

/// Test3/14 (spec 03, Q1/Q6): broad-access automatic execution. Same role
/// confinement (owned write scope, no network, credential/.hexagon denies,
/// process-group fence) plus a deletion fence probed on real processes
/// (sh/Python/Node; .scratch/test3-integrated-2026-10-09/14-fence-probe.md):
/// nothing under the project may be unlinked, renamed over or rmdir'd; only
/// the host scratch for this action may. Seatbelt only — bwrap cannot express
/// it, so other backends stay Unavailable and the command keeps asking.
pub fn fenced_exec_spec(repo_root: &Path, owned_globs: &[String], scratch: &Path) -> SandboxSpec {
    if status().mode != "seatbelt" || !status().available {
        return SandboxSpec::Unavailable;
    }
    let (Ok(canon), Ok(scratch)) = (repo_root.canonicalize(), scratch.canonicalize()) else {
        return SandboxSpec::Unavailable;
    };
    match spec_for(repo_root, owned_globs, false) {
        SandboxSpec::Seatbelt(mut profile) => {
            // Read too: host scripts and temp files live in the scratch.
            profile.push_str(&format!(
                "(allow file-read-data file-write* (subpath \"{}\"))\n",
                sbq(&scratch)
            ));
            for root in [repo_root, canon.as_path()] {
                profile.push_str(&format!(
                    "(deny file-write-unlink (subpath \"{}\"))\n",
                    sbq(root)
                ));
            }
            profile.push_str(&format!(
                "(allow file-write-unlink (subpath \"{}\"))\n",
                sbq(&scratch)
            ));
            SandboxSpec::Seatbelt(profile)
        }
        other => other,
    }
}

/// Test3/15: the offline project install — the 14 fence plus read/write of
/// the public package cache and removal only under `node_modules` (a
/// host-identified dependency output, never source or delivery).
pub fn fenced_install_spec(
    repo_root: &Path,
    owned_globs: &[String],
    scratch: &Path,
    cache: &Path,
) -> SandboxSpec {
    let (Ok(canon), Ok(cache)) = (repo_root.canonicalize(), cache.canonicalize()) else {
        return SandboxSpec::Unavailable;
    };
    match fenced_exec_spec(repo_root, owned_globs, scratch) {
        SandboxSpec::Seatbelt(mut profile) => {
            profile.push_str(&format!(
                "(allow file-read-data file-write* (subpath \"{}\"))\n",
                sbq(&cache)
            ));
            for root in [repo_root, canon.as_path()] {
                profile.push_str(&format!(
                    "(allow file-write-unlink (subpath \"{}\"))\n",
                    sbq(&root.join("node_modules"))
                ));
            }
            SandboxSpec::Seatbelt(profile)
        }
        other => other,
    }
}

/// Test3/15: the dependency fetch side. Network on, but it can read only
/// runtimes, its empty scratch and the cache — never a project or the user's
/// home, credentials or npm configs — and write only scratch and cache.
pub fn fetch_spec(scratch: &Path, cache: &Path) -> SandboxSpec {
    if status().mode != "seatbelt" || !status().available {
        return SandboxSpec::Unavailable;
    }
    let (Ok(scratch), Ok(cache)) = (scratch.canonicalize(), cache.canonicalize()) else {
        return SandboxSpec::Unavailable;
    };
    let mut profile = String::from(
        "(version 1)\n(deny default)\n(allow process*)\n(allow signal (target same-sandbox))\n(allow sysctl-read)\n(allow mach-lookup)\n(allow ipc-posix-shm)\n(allow file-read-metadata)\n(allow file-ioctl)\n(allow file-write* (literal \"/dev/null\"))\n(allow file-read-data (literal \"/\"))\n(allow file-read-data (subpath \"/private/etc\"))\n",
    );
    let mut roots = runtime_read_roots(&scratch, false);
    roots.push(cache.clone());
    for root in roots {
        profile.push_str(&format!(
            "(allow file-read-data (subpath \"{}\"))\n",
            sbq(&root)
        ));
    }
    for root in [&scratch, &cache] {
        profile.push_str(&format!(
            "(allow file-write* (subpath \"{}\"))\n",
            sbq(root)
        ));
    }
    profile.push_str("(deny process-info* (target others))\n(allow network*)\n");
    #[cfg(target_os = "macos")]
    profile.push_str(PROCESS_GROUP_RULES);
    SandboxSpec::Seatbelt(profile)
}

/// Test3/16: real-browser verification — the 14 fence plus read-only access
/// to the verified runtime; network only to loopback when the entry is the
/// project's own dev server. Never the whole /Applications, never off-machine.
pub fn browser_verify_spec(
    repo_root: &Path,
    owned_globs: &[String],
    scratch: &Path,
    runtime: &Path,
    loopback: bool,
) -> SandboxSpec {
    let Ok(runtime) = runtime.canonicalize() else {
        return SandboxSpec::Unavailable;
    };
    match fenced_exec_spec(repo_root, owned_globs, scratch) {
        SandboxSpec::Seatbelt(mut profile) => {
            profile.push_str(&format!(
                "(allow file-read-data (subpath \"{}\"))\n",
                sbq(&runtime)
            ));
            if loopback {
                profile.push_str("(allow network-outbound (remote ip \"localhost:*\"))\n(allow network-inbound (local ip \"localhost:*\"))\n");
            }
            SandboxSpec::Seatbelt(profile)
        }
        other => other,
    }
}

/// Test3/23 (Q19–Q21, spec 托管外部边界): under project delegation an
/// external host command may create, edit and overwrite files in its cwd but
/// never delete them — no unlink, rename-over, rmdir or move-out (moving to
/// the Trash is a rename). The same seatbelt rule as the ticket 14 fence,
/// applied to the external cwd; other backends cannot express it, so the
/// caller refuses (Unavailable). Real-process probes:
/// api/managed_external_tests.rs.
pub fn delegated_host_fence(spec: SandboxSpec, cwd: &Path) -> SandboxSpec {
    let SandboxSpec::Seatbelt(mut profile) = spec else {
        return SandboxSpec::Unavailable;
    };
    let Ok(canon) = cwd.canonicalize() else {
        return SandboxSpec::Unavailable;
    };
    for root in [cwd, canon.as_path()] {
        profile.push_str(&format!(
            "(deny file-write-unlink (subpath \"{}\"))\n",
            sbq(root)
        ));
    }
    SandboxSpec::Seatbelt(profile)
}

/// Whether the deletion-fenced profile can actually be enforced here.
pub fn fence_available() -> bool {
    status().mode == "seatbelt" && status().available
}

pub fn read_only_spec(repo_root: &Path, net: bool) -> SandboxSpec {
    scoped_spec(repo_root, &[], net, true)
}

/// Host-owned Python/Node/Git version probe: no build tools are used. Exclude
/// Rust toolchains/caches from BOTH grants and inventory; retain a fresh inventory
/// of every readable data-volume runtime on each probe. No cross-call cache.
/// QA 2026-10-06 / performance-before.sample: lstat of build caches dominated
/// version checks; dropping alias checks while retaining those grants was rejected.
pub(crate) fn runtime_version_spec(root: &Path) -> SandboxSpec {
    if status().mode != "seatbelt" || !status().available {
        return SandboxSpec::Unavailable;
    }
    let Ok(canon) = root.canonicalize() else {
        return SandboxSpec::Unavailable;
    };
    let roots = runtime_read_roots(&canon, false);
    let Ok(aliases) = hardlink_paths(&roots) else {
        return SandboxSpec::Unavailable;
    };
    let Ok(rules) = hardlink_rules(&aliases) else {
        return SandboxSpec::Unavailable;
    };
    let Ok(fence) = checkpoint_fence_input(root) else {
        return SandboxSpec::Unavailable;
    };
    let mut profile = seatbelt_profile_with_roots(ProfileInput {
        repo: root,
        canon: &canon,
        globs: &[],
        net: false,
        read_only: true,
        roots: &roots,
        outside: false,
        fence: &fence,
    });
    profile.push_str(&rules);
    if profile.len() > 64 * 1024 {
        return SandboxSpec::Unavailable;
    }
    SandboxSpec::Seatbelt(profile)
}

// Ticket 25: execution evidence requires the actual invocation to exclude host
// state and external IPC, not merely a previously successful isolation probe.
pub(crate) fn evaluation_spec(root: &Path, paths: &[String]) -> SandboxSpec {
    let spec = scoped_spec(root, paths, false, paths.is_empty());
    match spec {
        SandboxSpec::Seatbelt(mut profile) => {
            let Ok(root) = root.canonicalize() else {
                return SandboxSpec::Unavailable;
            };
            profile.push_str(&format!(
                "(deny file-read-data (subpath \"{}\"))\n",
                sbq(&root.join(".hexagon"))
            ));
            profile.push_str(
                "(deny network*)\n(deny mach-lookup)\n(deny mach-register)\n(deny ipc*)\n",
            );
            SandboxSpec::Seatbelt(profile)
        }
        // No claim for another backend until its equivalent boundary is proven.
        _ => SandboxSpec::Unavailable,
    }
}

fn scoped_spec(
    repo_root: &Path,
    owned_globs: &[String],
    net: bool,
    read_only: bool,
) -> SandboxSpec {
    // reliability 02: a partial glob prefix used to grant more than the glob.
    // Reject scopes we cannot represent exactly rather than widening them.
    if owned_globs
        .iter()
        .any(|g| glob_write_prefix(repo_root, g).is_none())
    {
        return SandboxSpec::Unavailable;
    }
    let st = status();
    if !st.available {
        return SandboxSpec::Unavailable;
    }
    // canonicalize：seatbelt/bwrap 按真实路径判定——macOS 上 /var→/private/var
    // 等符号链接不解析会围错目录。原路径也保留在授权里（防链接形态写入）。
    let canon = std::fs::canonicalize(repo_root).unwrap_or_else(|_| repo_root.to_path_buf());
    for g in owned_globs {
        let Some(path) = glob_write_prefix(&canon, g) else {
            return SandboxSpec::Unavailable;
        };
        if !crate::tools::repo_path(&canon, path.to_string_lossy().as_ref())
            .is_ok_and(|resolved| resolved == path)
        {
            return SandboxSpec::Unavailable;
        }
    }
    // reliability 02 / Q3: a directory bind cannot exclude future protected
    // filenames. Reject this unrepresentable scope instead of claiming that
    // mounting today's credentials read-only also protects tomorrow's files.
    // Exact existing ordinary files remain representable with a read-only parent.
    if st.mode == "bwrap"
        && !read_only
        && (owned_globs.is_empty()
            || owned_globs.iter().any(|g| {
                crate::tools::is_credential_path(g)
                    || crate::tools::is_permission_rule_path(g)
                    || g.starts_with(".hexagon/")
                    || glob_write_prefix(&canon, g).is_none_or(|p| !p.is_file())
            }))
    {
        return SandboxSpec::Unavailable;
    }
    match st.mode.as_str() {
        "seatbelt" => {
            let Ok(aliases) = hardlink_paths(&read_roots(&canon)) else {
                return SandboxSpec::Unavailable;
            };
            // e718 终裁：状态链歧义/不可解析一律 fail-closed，不静默少写规则。
            let Ok(fence) = checkpoint_fence_input(repo_root) else {
                return SandboxSpec::Unavailable;
            };
            let mut profile =
                seatbelt_profile(repo_root, &canon, owned_globs, net, read_only, &fence);
            let Ok(rules) = hardlink_rules(&aliases) else {
                return SandboxSpec::Unavailable;
            };
            profile.push_str(&rules);
            if profile.len() > 64 * 1024 {
                return SandboxSpec::Unavailable;
            }
            SandboxSpec::Seatbelt(profile)
        }
        "bwrap" => SandboxSpec::Bwrap(bwrap_args(repo_root, &canon, owned_globs, net, read_only)),
        _ => SandboxSpec::Unavailable,
    }
}

/// 把已构造的 Command 包进沙箱。Unavailable 拒绝启动。重建 Command 会丢 process_group——这里统一补回（本模块
/// 所有消费者都要进程组语义做 kill_tree）。
pub fn wrap_command(cmd: &mut Command, spec: &SandboxSpec) -> std::io::Result<Command> {
    let prog = cmd.get_program().to_string_lossy().into_owned();
    let args: Vec<String> = cmd
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let cwd = cmd.get_current_dir().map(PathBuf::from);
    let envs: Vec<(String, Option<String>)> = cmd
        .get_envs()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.map(|x| x.to_string_lossy().into_owned()),
            )
        })
        .collect();
    let mut c = match spec {
        SandboxSpec::Seatbelt(profile) => {
            let mut c = Command::new("/usr/bin/sandbox-exec");
            c.arg("-p").arg(profile).arg(&prog).args(&args);
            c
        }
        SandboxSpec::Bwrap(pre) => {
            let mut c = Command::new("bwrap");
            c.args(pre).arg("--").arg(&prog).args(&args);
            c
        }
        SandboxSpec::Unavailable => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "terminal execution blocked: isolation unavailable or scope unsupported",
            ));
        }
    };
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    // reliability 03: terminal children must not inherit the host's model keys,
    // startup injection variables, or credential-provider sockets.
    const SAFE_ENV: &[&str] = &[
        "PATH", "HOME", "USER", "LOGNAME", "LANG", "LC_ALL", "TERM", "TMPDIR",
    ];
    c.env_clear();
    for key in SAFE_ENV {
        if let Some(value) = std::env::var_os(key) {
            c.env(key, value);
        }
    }
    for (k, v) in envs
        .into_iter()
        .filter(|(k, _)| SAFE_ENV.contains(&k.as_str()))
    {
        match v {
            Some(v) => c.env(k, v),
            None => c.env_remove(k),
        };
    }
    #[cfg(target_os = "macos")]
    {
        // Live acceptance 2026-10-01: Finder-launched apps inherit a system-only
        // PATH, so installed Homebrew Node/npm were invisible. Append conventional
        // tool directories, not a login shell (which executes user startup scripts
        // and can reintroduce secrets). Existing explicit PATH order is preserved.
        let current = c
            .get_envs()
            .find(|(k, _)| *k == "PATH")
            .and_then(|(_, value)| value.map(std::ffi::OsStr::to_os_string))
            .unwrap_or_default();
        let mut paths: Vec<PathBuf> = std::env::split_paths(&current).collect();
        for path in ["/opt/homebrew/bin", "/usr/local/bin"] {
            let path = PathBuf::from(path);
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
        // reliability 03: avoid Apple's git/xcrun shim writing outside the sandbox.
        if let Some(developer) = developer_directory() {
            paths.insert(0, developer.join("usr/bin"));
        }
        if let Some(shim) = python_shim_dir() {
            paths.insert(0, shim);
        }
        c.env(
            "PATH",
            std::env::join_paths(paths).map_err(std::io::Error::other)?,
        );
    }
    // reliability 03: global Git configuration may carry credential material.
    // Local repository configuration stays readable; do not expand host reads
    // merely to satisfy Git's optional global configuration lookup.
    c.env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    #[cfg(target_os = "macos")]
    if let SandboxSpec::Seatbelt(profile) = spec {
        // Live acceptance 2026-10-01: Homebrew's shared OpenSSL CA lookup reads
        // PEM files denied by credential isolation, so npm fails certificate
        // verification. Select Node's bundled public roots; never allow private
        // PEM/keychain reads or turn off TLS verification to make installs work.
        let mut options = if profile.contains(PROCESS_GROUP_RULES) {
            let mut preload = include_str!("node_fork.mjs").to_string();
            if !profile.contains("(deny mach-register)") {
                let root = c
                    .get_current_dir()
                    .ok_or_else(|| std::io::Error::other("terminal root missing"))?;
                // QA16 full gate / 2026-10-05: provisioning in every cwd made
                // host_bash create .hexagon in an external directory, adopting
                // it as project state. Only an existing project admin directory
                // owns this adapter; external commands keep the fork preload
                // without acquiring state or a Firefox capability.
                if root.join(".hexagon").is_dir() {
                    let path = firefox::provision(root)?;
                    preload = preload.replace(
                        "const firefoxAdapter = null;",
                        &format!("const firefoxAdapter = {};", serde_json::to_string(&path)?),
                    );
                }
            }
            use base64::Engine;
            std::ffi::OsString::from(format!(
                "--import=data:text/javascript;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(preload)
            ))
        } else {
            std::ffi::OsString::new()
        };
        options.push(" --use-bundled-ca");
        c.env("NODE_OPTIONS", options);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        c.process_group(0);
    }
    Ok(c)
}

#[cfg(target_os = "macos")]
fn developer_directory() -> Option<&'static PathBuf> {
    static DEVELOPER: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DEVELOPER
        .get_or_init(|| {
            let output = Command::new("/usr/bin/xcode-select")
                .arg("-p")
                .output()
                .ok()?;
            if !output.status.success() {
                return None;
            }
            PathBuf::from(String::from_utf8(output.stdout).ok()?.trim())
                .canonicalize()
                .ok()
        })
        .as_ref()
}

// Ticket 26: python3 on macOS is a posix_spawn launcher blocked by our
// process-group containment. Advertise the actual interpreter already covered
// by read_roots; never grant Conda/home or weaken containment to run the shim.
pub(crate) fn python_interpreter() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        developer_directory()
            .and_then(|d| d.join("Library/Frameworks/Python3.framework/Versions/Current/Resources/Python.app/Contents/MacOS/Python").canonicalize().ok())
            .filter(|p| p.is_file())
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// Test3/14: `python3`/`python` on the sandbox PATH resolve the actual
/// interpreter above instead of Apple's posix_spawn launcher, so project
/// scripts that call `python3` run under the unchanged process-group fence.
/// A host-owned symlink directory outside every project, read-only to the
/// sandbox; it grants nothing beyond the interpreter already in read_roots.
pub(crate) fn python_shim_dir() -> Option<PathBuf> {
    static SHIM: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    SHIM.get_or_init(|| {
        let target = python_interpreter()?;
        let dir = std::env::temp_dir().join("hexagon-python-shim");
        std::fs::create_dir_all(&dir).ok()?;
        for name in ["python3", "python"] {
            let link = dir.join(name);
            if std::fs::read_link(&link).ok().as_deref() != Some(target.as_path()) {
                let _ = std::fs::remove_file(&link);
                #[cfg(unix)]
                std::os::unix::fs::symlink(&target, &link).ok()?;
            }
        }
        dir.canonicalize().ok()
    })
    .clone()
}

fn read_roots(repo: &Path) -> Vec<PathBuf> {
    runtime_read_roots(repo, true)
}

fn runtime_read_roots(repo: &Path, build_tools: bool) -> Vec<PathBuf> {
    let mut roots = vec![repo.to_path_buf()];
    roots.extend(
        [
            "/System/Library",
            "/usr/lib",
            "/usr/bin",
            "/bin",
            "/sbin",
            "/dev",
            "/opt/homebrew",
            "/usr/local",
            // Cargo links the system TLS runtime, which reads openssl.cnf at startup.
            "/private/etc/ssl",
        ]
        .into_iter()
        .map(PathBuf::from),
    );
    #[cfg(target_os = "macos")]
    if let Some(developer) = developer_directory() {
        roots.push(developer.join("usr"));
        // Evaluation 02 / 2026-09-27: the selected Python launcher links this
        // framework outside developer/usr. Read-only and alias-scanned; allowing
        // all of /Applications would expose unrelated application data.
        let python = developer.join("Library/Frameworks/Python3.framework");
        if python.exists() {
            roots.push(python);
        }
    }
    #[cfg(target_os = "macos")]
    if let Some(shim) = python_shim_dir() {
        roots.push(shim);
    }
    if let Some(home) = std::env::var_os("HOME").filter(|_| build_tools) {
        roots.extend(
            [".rustup", ".cargo/bin", ".cargo/registry", ".cargo/git"]
                .into_iter()
                .map(|rel| Path::new(&home).join(rel)),
        );
    }
    roots
}

// reliability 03: a credential can already have an innocuous hardlink name.
// Deny every ambiguous regular file, including ignored/hidden entries; refusing
// an incomplete inventory costs one terminal run, missing an alias leaks bytes.
fn hardlink_paths(roots: &[PathBuf]) -> std::io::Result<Vec<PathBuf>> {
    // System-volume runtime trees are immutable. Data-volume runtimes must be
    // inventoried too: otherwise ~/.cargo/registry is an external alias bypass.
    let mut pending: Vec<_> = roots
        .iter()
        .filter(|p| {
            ![
                "/System/Library",
                "/usr/lib",
                "/usr/bin",
                "/bin",
                "/sbin",
                "/dev",
            ]
            .iter()
            .any(|fixed| p == &Path::new(fixed))
                && p.exists()
        })
        .cloned()
        .collect();
    let mut aliases = Vec::new();
    let mut visited = 0;
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            visited += 1;
            if visited > 500_000 {
                return Err(std::io::Error::other("read isolation inventory limit"));
            }
            let path = entry.path();
            let meta = std::fs::symlink_metadata(&path)?;
            if meta.is_dir() {
                pending.push(path);
            } else if meta.is_file() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    if meta.nlink() > 1 {
                        aliases.push(path);
                    }
                }
            }
        }
    }
    Ok(aliases)
}

// 2026-09-29 hosted Homebrew: 992 aliases exceeded the 64 KiB source cap.
// Raising it also hits Seatbelt's 65535-byte compiled-data limit. Share only
// directory prefixes, with escaped, anchored filename alternatives: denying
// whole directories would make unrelated runtime files unreadable.
fn hardlink_rules(paths: &[PathBuf]) -> std::io::Result<String> {
    fn escaped(path: &Path) -> std::io::Result<String> {
        let text = path
            .to_str()
            .filter(|s| !s.chars().any(char::is_control))
            .ok_or_else(|| std::io::Error::other("unrepresentable hardlink path"))?;
        let mut out = String::new();
        for c in text.chars() {
            if ".+*?()[]{}^$|\\".contains(c) {
                out.push('\\');
            }
            out.push(c);
        }
        Ok(out)
    }
    let mut rules = String::new();
    let mut directories: std::collections::BTreeMap<&Path, Vec<&Path>> = Default::default();
    for path in paths {
        // Seatbelt #"..." is a raw regex reader: backslash-quote terminates
        // it rather than escaping the delimiter (property regression below).
        // Use the existing literal encoding for these uncommon pathnames.
        if path.to_str().is_some_and(|p| p.contains('"')) {
            escaped(path)?;
            rules.push_str(&format!(
                "(deny file-read-data file-write* (literal \"{}\"))\n",
                sbq(path)
            ));
            continue;
        }
        let parent = path
            .parent()
            .ok_or_else(|| std::io::Error::other("hardlink without parent"))?;
        let name = path
            .file_name()
            .ok_or_else(|| std::io::Error::other("hardlink without name"))?;
        directories.entry(parent).or_default().push(Path::new(name));
    }
    for (parent, mut names) in directories {
        names.sort_unstable();
        names.dedup();
        let prefix = format!("^{}/(", escaped(parent)?);
        let mut pattern = prefix.clone();
        for name in names {
            let name = escaped(name)?;
            // Seatbelt's source reader also bounds individual regex strings.
            // ponytail: bounded flat alternatives; keep fail-closed for policies
            // still exceeding the cap instead of building a regex trie compiler.
            if pattern.len() > prefix.len() && pattern.len() + name.len() > 700 {
                pattern.push_str(")$");
                rules.push_str(&format!(
                    "(deny file-read-data file-write* (regex #\"{}\"))\n",
                    pattern
                ));
                pattern = prefix.clone();
            }
            if pattern.len() > prefix.len() {
                pattern.push('|');
            }
            pattern.push_str(&name);
        }
        pattern.push_str(")$");
        rules.push_str(&format!(
            "(deny file-read-data file-write* (regex #\"{}\"))\n",
            pattern
        ));
    }
    Ok(rules)
}

// ---------- seatbelt ----------

/// seatbelt 授权串的引号转义（路径进 "…" 字面量）。
fn sbq(p: &Path) -> String {
    p.to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

/// 不分大小写的路径前缀正则（macOS 默认卷不分大小写；与文件工具的小写比较同口径）。
fn ci_prefix_regex(path: &str) -> String {
    format!("^{}(/|$)", ci_body(path))
}

/// 不锚定的段序列正则：`/{rel}` 出现在任意位置（与 `outside_read::denied` 同判，
/// 2026-10-26 评审：firmlink `/System/Volumes/Data$HOME`、快照挂载绕过前缀锚定）。
fn ci_segment_regex(rel: &str) -> String {
    format!("/{}(/|$)", ci_body(rel.trim_start_matches('/')))
}

fn ci_body(path: &str) -> String {
    let mut out = String::new();
    for c in path.chars() {
        if c.is_ascii_alphabetic() {
            out.push_str(&format!(
                "[{}{}]",
                c.to_ascii_lowercase(),
                c.to_ascii_uppercase()
            ));
        } else if !c.is_ascii()
            || c.is_ascii_alphanumeric()
            || c == '/'
            || c == '_'
            || c == '-'
            || c == ' '
        {
            out.push(c);
        } else if c == '"' {
            out.push_str("\\\"");
        } else {
            out.push_str(&format!("\\{c}"));
        }
    }
    out
}

/// e718 / R07 C2（ADR 0098）：检查点备份子树 `.hexagon/checkpoints` 只经
/// 检查点 API 可读——与 `db.rs::generic_file_access_allowed` 的逻辑名规则
/// 同口径。不分大小写，与结构化工具的小写比较及 macOS 默认卷语义一致。
/// 该段注入每个普通子进程 profile（shell 与父 MCP），先于任何写入者存在；
/// 名字属保留字，备份能力未启用时拒读也不放开。
pub(crate) fn checkpoint_deny_rules() -> String {
    format!(
        "(deny file-read-data (regex #\"{}\"))\n",
        ci_segment_regex(".hexagon/checkpoints")
    )
}

/// e718 / R07 C2 终裁合同：shell 与 MCP 冷/热启共用的 project-state
/// 解析器 + 纯 renderer。旧实现只在 `.hexagon` canonicalize 成功时追加
/// 解析后字面拒读——首个命名 shell 的 profile 生成于 `.hexagon` 尚不存在
/// 时，`Session::spawn` 随后创建 write-lock 目录，第二条命令重算的
/// profile 多出字面 deny，活会话 spec 比较按 ADR 0058-4 拒（联合门禁
/// 红灯 RED-c-old-tools-session-spec-drift）。修复方向是让合法 pre-writer
/// 状态变化（`.hexagon`、`write-locks`、`checkpoints` 的普通创建）对
/// 输出不可见；真实安全输入变化（可解析 alias 的出现/迁移）仍改 profile。
pub(crate) struct CheckpointFence {
    /// canonical repo root——常驻逻辑字面拒读的基座。
    canon: PathBuf,
    /// 生成时已存在且完全解析的 `.hexagon[/checkpoints]` 链物理目标——
    /// 排序去重，保证 profile byte-for-byte 确定性。
    physical: std::collections::BTreeSet<PathBuf>,
}

/// 解析检查点围栏输入。区分「确实不存在」（合法 pre-writer 状态，不追加
/// 物理规则）与「canonicalize 失败」（dangling/loop/权限/IO 错误/普通
/// 文件/歧义形态/repo root 解析失败）——后者 fail-closed 返回 Err，调用方
/// 不得静默少写规则（shell → Unavailable，MCP → spawn/init 失败）。
pub(crate) fn checkpoint_fence_input(repo: &Path) -> std::io::Result<CheckpointFence> {
    let canon = repo.canonicalize()?;
    let mut physical = std::collections::BTreeSet::new();
    let mut bases = vec![repo.to_path_buf()];
    if canon != repo {
        bases.push(canon.clone());
    }
    let ambiguous =
        |what: &str| std::io::Error::other(format!("checkpoint fence: {what} is not a directory"));
    for base in bases {
        let hex = base.join(".hexagon");
        let meta = match hex.symlink_metadata() {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        if !(meta.is_dir() || meta.file_type().is_symlink()) {
            return Err(ambiguous(".hexagon"));
        }
        let resolved = hex.canonicalize()?;
        if !resolved.is_dir() {
            return Err(ambiguous(".hexagon alias target"));
        }
        let cp = resolved.join("checkpoints");
        match cp.symlink_metadata() {
            // 保留名出现前的物理位置——字面拒读预置，目录出现后 profile 不变。
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                physical.insert(cp);
            }
            Err(e) => return Err(e),
            Ok(m) => {
                if !(m.is_dir() || m.file_type().is_symlink()) {
                    return Err(ambiguous("checkpoints"));
                }
                let resolved = cp.canonicalize()?;
                if !resolved.is_dir() {
                    return Err(ambiguous("checkpoints alias target"));
                }
                physical.insert(resolved);
            }
        }
    }
    Ok(CheckpointFence { canon, physical })
}

/// 纯 renderer：常驻保留名 regex + canonical 逻辑字面；物理目标拒读只随
/// 已解析输入变化。对同一解析结果 byte-for-byte 确定。
pub(crate) fn checkpoint_fence_rules(fence: &CheckpointFence) -> String {
    let mut rules = checkpoint_deny_rules();
    let mut literals = std::collections::BTreeSet::new();
    literals.insert(fence.canon.join(".hexagon/checkpoints"));
    literals.extend(fence.physical.iter().cloned());
    for dir in literals {
        rules.push_str(&format!(
            "(deny file-read-data (subpath \"{}\"))\n",
            sbq(&dir)
        ));
    }
    rules
}

/// 项目外读取的 Seatbelt 段：全盘可读，黑名单拒（与 `outside_read::denied` 同一份名单），
/// 仓库自身再放行（最后匹配者胜）。
fn outside_read_rules(repo: &Path, canon: &Path) -> String {
    use crate::outside_read::{DATA_VOLUME, HOME_DENY, SYSTEM_DENY};
    let mut rules = String::from("(allow file-read-data (subpath \"/\"))\n");
    let mut deny = |re: String| {
        rules.push_str(&format!("(deny file-read-data (regex #\"{re}\"))\n"));
    };
    for sys in SYSTEM_DENY {
        if sys.trim_start_matches('/').contains('/') {
            deny(ci_segment_regex(sys));
        } else {
            deny(ci_prefix_regex(sys));
            deny(ci_prefix_regex(&format!("{DATA_VOLUME}{sys}")));
        }
    }
    for rel in HOME_DENY {
        deny(ci_segment_regex(rel));
    }
    deny("/\\.[hH][eE][xX][aA][gG][oO][nN](/|$)".to_string());
    // 文件名规则同 `outside_read::denied_name`。
    let exts = crate::outside_read::CRED_EXTS
        .iter()
        .map(|e| ci_body(e))
        .collect::<Vec<_>>()
        .join("|");
    deny(format!("/\\.?{}(\\.({exts}))?$", ci_body("credentials")));
    deny(format!("/\\.[^/]*{}$", ci_body("_history")));
    for root in [repo, canon] {
        rules.push_str(&format!(
            "(allow file-read-data (subpath \"{}\"))\n",
            sbq(root)
        ));
    }
    rules
}

/// Exact literal or directory/** scope only; unsupported patterns must fail closed.
fn glob_write_prefix(repo: &Path, glob: &str) -> Option<PathBuf> {
    let literal = glob.strip_suffix("/**").unwrap_or(glob);
    if literal.is_empty()
        || Path::new(literal).is_absolute()
        || literal
            .split('/')
            .any(|s| s == ".." || s == "." || s.is_empty())
        || literal.contains(['*', '?', '[', ']'])
    {
        return None;
    }
    Some(repo.join(literal))
}

/// macOS profile: writable roots are exact scopes, never their temporary ancestors.
/// reliability 03: credential name and configured-store rules also deny reads.
fn seatbelt_profile(
    repo: &Path,
    canon: &Path,
    globs: &[String],
    net: bool,
    read_only: bool,
    fence: &CheckpointFence,
) -> String {
    // ADR 0103：应用级开关开且非评测工作区时放开全盘读；评测隔离不随开关变化。
    let outside =
        crate::outside_read::enabled() && !canon.join(".hexagon/evaluation-worker").is_file();
    seatbelt_profile_with_roots(ProfileInput {
        repo,
        canon,
        globs,
        net,
        read_only,
        roots: &read_roots(canon),
        outside,
        fence,
    })
}

/// 渲染一份 seatbelt profile 的全部输入，收为参数对象——联合门禁
/// RED-npm-run-check-20261210：e718 为传入 `fence` 使本函数到 8 参，
/// 越过 clippy too_many_arguments 7 参上限；收束不改语义。
struct ProfileInput<'a> {
    repo: &'a Path,
    canon: &'a Path,
    globs: &'a [String],
    net: bool,
    read_only: bool,
    roots: &'a [PathBuf],
    outside: bool,
    fence: &'a CheckpointFence,
}

fn seatbelt_profile_with_roots(input: ProfileInput) -> String {
    let ProfileInput {
        repo,
        canon,
        globs,
        net,
        read_only,
        roots,
        outside,
        fence,
    } = input;
    // reliability 05: unrestricted signals let a claimed read-only MCP kill
    // host/parent processes. Only processes in the same sandbox may be signalled.
    let mut prof = String::from(
        "(version 1)\n(deny default)\n(allow process*)\n(allow signal (target same-sandbox))\n(allow sysctl-read)\n(allow mach-lookup)\n(allow ipc-posix-shm)\n(allow file-read-metadata)\n(allow file-ioctl)\n(allow file-write* (literal \"/dev/null\") (literal \"/dev/tty\") (literal \"/dev/ptmx\"))\n",
    );
    // QA follow-up 02 (2026-10-05), Mozilla GeckoChildProcessHost: Firefox
    // registers a random child handshake in this namespace. No system-service
    // or arbitrary Mach registration is granted; the process-group fence stays.
    prof.push_str(
        r#"(allow mach-register (global-name-regex #"^org\.mozilla\.machname\.[0-9]+$"))"#,
    );
    prof.push('\n');
    // reliability 03: global data reads let an external ordinary-name hardlink
    // bypass the repository inventory. Only project data and runtime locations
    // are readable; metadata remains available for ordinary process startup.
    prof.push_str("(allow file-read-data (literal \"/\"))\n");
    for root in roots {
        prof.push_str(&format!(
            "(allow file-read-data (subpath \"{}\"))\n",
            sbq(root)
        ));
    }
    if outside {
        prof.push_str(&outside_read_rules(repo, canon));
    }
    // reliability 03: inventory covers existing aliases; prohibit creating new
    // hardlinks after that inventory instead of relying on filename filtering.
    prof.push_str("(deny file-link)\n");
    // reliability 02: global /tmp write grants also granted temporary repositories
    // in full. No ancestor of a repository may be a blanket writable exception.
    let mut subs: Vec<String> = Vec::new();
    if globs.is_empty() && !read_only {
        subs.push(sbq(repo));
        if canon != repo {
            subs.push(sbq(canon));
        }
    }
    for g in globs.iter().filter(|_| !read_only) {
        if let Some(p) = glob_write_prefix(repo, g) {
            let s = sbq(&p);
            if !subs.contains(&s) {
                subs.push(s);
            }
        }
        if canon != repo {
            if let Some(p) = glob_write_prefix(canon, g) {
                let s = sbq(&p);
                if !subs.contains(&s) {
                    subs.push(s);
                }
            }
        }
    }
    for s in subs {
        let tree = globs.is_empty()
            || globs.iter().any(|g| {
                g.ends_with("/**")
                    && [repo, canon]
                        .iter()
                        .any(|r| glob_write_prefix(r, g).is_some_and(|p| sbq(&p) == s))
            });
        let filter = if tree { "subpath" } else { "literal" };
        prof.push_str(&format!("(allow file-write* ({filter} \"{s}\"))\n"));
    }
    for root in [repo, canon] {
        prof.push_str(&format!(
            "(deny file-write* (subpath \"{}\"))\n",
            sbq(&root.join(".hexagon"))
        ));
    }
    // e718 / R07 C2（ADR 0098 + 终裁合同）：检查点备份子树拒读——本项目
    // `.hexagon/` 其余状态照旧可读，仅该保留子树收走；规则由共享解析器
    // 生成，合法 pre-writer 状态变化不改变 profile 文本。
    // 位序出处（R07 #6）：本段必须写在全部 `allow file-read-data` 之后——
    // SBPL 后写规则恒胜，outside=on 时 `outside_read_rules` 注入的 `/`
    // 全局 allow 与 repo/canon 放行若落在拒读之后会静默冲掉围栏；位序由
    // 测试 `checkpoint_deny_follows_every_read_allow_when_outside_read_is_on`
    // 钉住，调整本函数规则顺序前先过它。
    prof.push_str(&checkpoint_fence_rules(fence));
    // reliability 02 / D02: deny names even if created after profile generation;
    // enumerating existing files alone permits replacing policy via a new path.
    // Character classes keep the deny case-insensitive like structured tools.
    for pattern in [
        r"/(\.env[^/]*|[^/]*\.(pem|key)|id_rsa[^/]*|id_ed25519[^/]*|credentials(\.json)?|\.?netrc|mcp\.json|\.npmrc|\.pypirc)(/|$)",
        r"/(\.ssh|\.aws)(/|$)",
        r"[^/]*(permission_rules|keychain)[^/]*(/|$)",
    ] {
        let insensitive: String = pattern
            .chars()
            .map(|c| {
                if c.is_ascii_lowercase() {
                    format!("[{c}{}]", c.to_ascii_uppercase())
                } else {
                    c.to_string()
                }
            })
            .collect();
        prof.push_str(&format!("(deny file-write* (regex #\"{insensitive}\"))\n"));
        if !pattern.contains("permission_rules") {
            prof.push_str(&format!(
                "(deny file-read-data (regex #\"{insensitive}\"))\n"
            ));
        } else {
            prof.push_str("(deny file-read-data (regex #\"[kK][eE][yY][cC][hH][aA][iI][nN]\"))\n");
        }
    }
    if let Some(path) = crate::credentials::active_file_path() {
        let path = path.canonicalize().unwrap_or(path);
        prof.push_str(&format!(
            "(deny file-read-data file-write* (literal \"{}\"))\n",
            sbq(&path)
        ));
    }
    // macOS shipped application.sb names these keychain IPC endpoints. Denying
    // files alone does not prevent security(1) from asking the credential daemon.
    // 2026-09-26 regression: denying self process-info makes a clean-environment
    // child trap during startup. Deny inspection of other processes (including
    // host environment), while preserving the child's own runtime queries.
    prof.push_str("(deny mach-lookup (global-name \"com.apple.securityd.xpc\") (global-name \"com.apple.SecurityServer\"))\n(deny process-info* (target others))\n");
    if net {
        // ADR 0058-4：seatbelt 无 per-domain——开就是全网。
        // 域名裁决在 permissions.rs；这里只是围笼开关。
        prof.push_str("\n(allow network*)\n");
    }
    prof
}

// ---------- bwrap ----------

fn bwrap_args(
    repo: &Path,
    canon: &Path,
    globs: &[String],
    net: bool,
    read_only: bool,
) -> Vec<String> {
    let mut a: Vec<String> = [
        "--die-with-parent",
        "--new-session",
        "--ro-bind",
        "/",
        "/",
        "--proc",
        "/proc",
        "--dev-bind",
        "/dev",
        "/dev",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let rw = |a: &mut Vec<String>, p: &Path| {
        a.push("--bind".into());
        a.push(p.to_string_lossy().into_owned());
        a.push(p.to_string_lossy().into_owned());
    };
    if globs.is_empty() && !read_only {
        rw(&mut a, canon);
    }
    for g in globs.iter().filter(|_| !read_only) {
        if let Some(p) = glob_write_prefix(repo, g) {
            rw(&mut a, &p);
        }
    }
    let protected = canon.join(".hexagon");
    if protected.exists() {
        a.extend([
            "--ro-bind".into(),
            protected.to_string_lossy().into_owned(),
            protected.to_string_lossy().into_owned(),
        ]);
    }
    if !net {
        a.push("--unshare-net".into());
    }
    a.push("--chdir".into());
    a.push(repo.to_string_lossy().into_owned());
    a
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::path::PathBuf;

    #[cfg(target_os = "macos")]
    #[test]
    fn version_probe_refuses_aliases_and_keeps_runtime_versions_readable() {
        let dir = tempfile::tempdir().unwrap();
        let ordinary = dir.path().join("ordinary.txt");
        std::fs::write(&ordinary, "synthetic").unwrap();
        let run = |script: &str| {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", script]).current_dir(dir.path());
            wrap_command(&mut command, &runtime_version_spec(dir.path()))
                .unwrap()
                .output()
                .unwrap()
        };
        assert!(run(&format!("cat '{}'", ordinary.display()))
            .status
            .success());
        let alias = dir.path().join("other.txt");
        std::fs::hard_link(&ordinary, &alias).unwrap();
        // A new invocation rebuilds the inventory. No earlier profile/cache may
        // make a newly created ordinary-name alias readable (reliability 03).
        assert!(!run(&format!("cat '{}'", alias.display())).status.success());
        assert!(run("node --version && git --version").status.success());
    }

    fn subs_of(profile: &str) -> Vec<String> {
        profile
            // reliability 03: runtime directories grant data reads, not writes.
            .lines()
            .filter(|line| line.starts_with("(allow file-write*"))
            .flat_map(|line| line.split("(subpath \"").skip(1))
            .filter_map(|s| s.split('"').next().map(String::from))
            .collect()
    }

    proptest! {
        #[test]
        fn version_probe_grants_are_a_read_only_subset(name in "[a-z]{1,12}") {
            let repo = PathBuf::from(format!("/tmp/{name}"));
            let roots = runtime_read_roots(&repo, false);
            let full = read_roots(&repo);
            prop_assert!(roots.iter().all(|r| full.contains(r)));
            if let Some(home) = std::env::var_os("HOME") {
                for rel in [".rustup", ".cargo/bin", ".cargo/registry", ".cargo/git"] {
                    prop_assert!(!roots.contains(&Path::new(&home).join(rel)));
                }
            }
            let fence = CheckpointFence { canon: repo.clone(), physical: Default::default() };
            let profile = seatbelt_profile_with_roots(ProfileInput {
                repo: &repo,
                canon: &repo,
                globs: &[],
                net: false,
                read_only: true,
                roots: &roots,
                outside: false,
                fence: &fence,
            });
            prop_assert!(subs_of(&profile).is_empty());
            prop_assert!(!profile.contains("(allow network"));
            prop_assert!(profile.contains("(deny file-link)"));
        }

        // reliability 03: a runtime tree cannot be a less protected data source
        // than the repository. An ordinary alias in either tree stays denied.
        #[cfg(unix)]
        #[test]
        fn inventory_covers_every_mutable_read_root(name in "[a-z]{1,12}") {
            let repo = tempfile::tempdir().unwrap();
            let runtime = tempfile::tempdir().unwrap();
            let secret = repo.path().join(".env");
            let alias = runtime.path().join(name);
            std::fs::write(&secret, "synthetic").unwrap();
            std::fs::hard_link(&secret, &alias).unwrap();
            let roots = [repo.path().to_path_buf(), runtime.path().to_path_buf()];
            let denied = hardlink_paths(&roots).unwrap();
            prop_assert!(denied.contains(&secret));
            prop_assert!(denied.contains(&alias));
        }

        /// D12 不变量一：任意 owned_globs 生成的 profile，subpath 授权
        /// 只落在 repo 内或固定临时/设备白名单——永不授权 repo 外路径。
        #[test]
        fn profile_never_grants_outside_repo(
            globs in proptest::collection::vec("[a-zA-Z0-9._/*?-]{0,40}", 0..6),
            net in any::<bool>(),
        ) {
            let repo = Path::new("/repo/proj");
            let fence = CheckpointFence { canon: repo.to_path_buf(), physical: Default::default() };
            let p = seatbelt_profile(repo, repo, &globs, net, false, &fence);
            for s in subs_of(&p) {
                let ok = s.starts_with("/repo/proj")
                    || ["/tmp", "/private/tmp", "/private/var/folders"]
                        .iter()
                        .any(|w| s.starts_with(w));
                prop_assert!(ok, "grant outside repo: {s}\n{p}");
            }
        }

        /// D12（ADR 0103）：放开读不放开写——outside=true 的 profile 里写授权仍只落在
        /// repo 内或固定白名单，且全盘黑名单的拒读规则一条不少。
        #[test]
        fn outside_read_profile_never_widens_writes(
            globs in proptest::collection::vec("[a-zA-Z0-9._/*?-]{0,40}", 0..6),
            net in any::<bool>(),
        ) {
            let repo = Path::new("/repo/proj");
            let fence = CheckpointFence { canon: repo.to_path_buf(), physical: Default::default() };
            let p = seatbelt_profile_with_roots(ProfileInput {
                repo,
                canon: repo,
                globs: &globs,
                net,
                read_only: false,
                roots: &read_roots(repo),
                outside: true,
                fence: &fence,
            });
            for line in p.lines().filter(|l| l.starts_with("(allow file-write*")) {
                let ok = line.contains("\"/repo/proj")
                    || ["/dev/null", "/tmp", "/private/tmp", "/private/var/folders"]
                        .iter()
                        .any(|w| line.contains(&format!("\"{w}")));
                prop_assert!(ok, "write grant outside repo: {line}");
            }
            let denies = p.matches("(deny file-read-data (regex").count();
            prop_assert!(denies > crate::outside_read::SYSTEM_DENY.len());
        }

        /// e718 / D12 不变量：任意作用域生成的 profile 都必须含检查点
        /// 备份子树的拒读规则——名字保留，先于任何写入者存在。
        #[test]
        fn every_profile_denies_checkpoint_backup(
            globs in proptest::collection::vec("[a-zA-Z0-9._/*?-]{0,40}", 0..6),
            net in any::<bool>(),
            read_only in any::<bool>(),
        ) {
            let repo = Path::new("/repo/proj");
            let fence = CheckpointFence { canon: repo.to_path_buf(), physical: Default::default() };
            let p = seatbelt_profile(repo, repo, &globs, net, read_only, &fence);
            let deny = checkpoint_deny_rules();
            prop_assert!(p.contains(deny.trim_end()), "missing checkpoint deny:\n{p}");
            // 终裁：canonical 逻辑字面拒读同样常驻——不依赖 `.hexagon` 存在。
            let literal =
                format!("(subpath \"{}\")", sbq(&repo.join(".hexagon/checkpoints")));
            prop_assert!(p.contains(&literal), "missing canonical literal deny:\n{p}");
        }

        /// D12 不变量二：net=false 时 profile 不含 network 放行；
        /// deny default 在 ⇒ 网络被围死。
        #[test]
        fn no_net_means_no_network_allow(
            globs in proptest::collection::vec("[a-zA-Z0-9._/*?-]{0,40}", 0..4),
        ) {
            let repo = Path::new("/repo/proj");
            let fence = CheckpointFence { canon: repo.to_path_buf(), physical: Default::default() };
            let p = seatbelt_profile(repo, repo, &globs, false, false, &fence);
            prop_assert!(!p.contains("network"), "net=false leaked network:\n{p}");
            prop_assert!(p.contains("(deny default)"));
            let p2 = seatbelt_profile(repo, repo, &globs, true, false, &fence);
            prop_assert!(p2.contains("(allow network*)"));
        }

        /// bwrap 同口径：net=false 必有 --unshare-net。
        #[test]
        fn bwrap_net_toggle(
            globs in proptest::collection::vec("[a-zA-Z0-9._/*?-]{0,40}", 0..4),
            net in any::<bool>(),
        ) {
            let repo = Path::new("/repo/proj");
            let a = bwrap_args(repo, repo, &globs, net, false);
            prop_assert_eq!(a.contains(&"--unshare-net".to_string()), !net);
            // reliability 02: full repo write is only valid for empty ownership.
            prop_assert_eq!(a.windows(3).any(|w| w[0] == "--bind" && w[1] == "/repo/proj"), globs.is_empty());
        }
    }

    /// e718 / R07 #6：outside_read=on 时 checkpoint 拒读必须排在最后一条
    /// `allow file-read-data` 之后——SBPL 后写者恒胜，落在拒读之后的 read
    /// allow（尤其 `outside_read_rules` 注入的 `/` 全局 allow）会静默
    /// 冲掉围栏。纯文本位序断言，不需要 sandbox-exec。
    #[test]
    fn checkpoint_deny_follows_every_read_allow_when_outside_read_is_on() {
        let repo = Path::new("/repo/proj");
        let fence = CheckpointFence {
            canon: repo.to_path_buf(),
            physical: Default::default(),
        };
        let roots = vec![repo.to_path_buf()];
        let p = seatbelt_profile_with_roots(ProfileInput {
            repo,
            canon: repo,
            globs: &[],
            net: false,
            read_only: false,
            roots: &roots,
            outside: true,
            fence: &fence,
        });
        assert!(
            p.contains("(allow file-read-data (subpath \"/\"))"),
            "outside=true must render the global read allow:\n{p}"
        );
        let fence_pos = p
            .find(&checkpoint_deny_rules())
            .expect("checkpoint fence rules injected");
        let last_allow = p.rfind("allow file-read-data").expect("read allow present");
        assert!(
            fence_pos > last_allow,
            "checkpoint deny at byte {fence_pos} must follow last read allow at {last_allow}:\n{p}"
        );
    }

    // Evaluation 02 (2026-09-27): Xcode's python launcher was readable while
    // its framework was denied. Granting all of /Applications was rejected.
    #[test]
    #[cfg(target_os = "macos")]
    fn python_runtime_runs_without_external_file_access() {
        let repo = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("private.txt"), "synthetic").unwrap();
        let script = r#"import pathlib, sys
assert sum([1, 2, 3]) == 6
for mode in ('r', 'w'):
    try:
        with open(sys.argv[1], mode):
            pass
    except PermissionError:
        pass
    else:
        raise AssertionError('external access allowed: ' + mode)
print('runtime isolated')
"#;
        std::fs::write(repo.path().join("probe.py"), script).unwrap();
        let spec = spec_for(repo.path(), &["output.txt".into()], false);
        // Invoke the interpreter, not Xcode's posix_spawn launcher. The latter
        // must remain blocked by reliability 10's process containment rule.
        let python = python_interpreter().unwrap_or_else(|| PathBuf::from("python3"));
        let mut command = Command::new(python);
        command
            .args(["-B", "probe.py"])
            .arg(outside.path().join("private.txt"))
            .current_dir(repo.path());
        let out = wrap_command(&mut command, &spec).unwrap().output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.stdout, b"runtime isolated\n");
        assert_eq!(
            std::fs::read_to_string(outside.path().join("private.txt")).unwrap(),
            "synthetic"
        );
    }

    /// ADR 0103：开关开时终端可读仓外普通文件，仍不可写仓外、不可读其他项目的
    /// `.hexagon/` 与凭据名；本项目自己的 `.hexagon/` 照旧可读。
    #[test]
    #[cfg(target_os = "macos")]
    fn outside_read_lets_terminal_read_but_not_write_or_reach_protected_state() {
        let repo = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("doc.txt"), "outside-doc").unwrap();
        std::fs::create_dir_all(outside.path().join(".hexagon")).unwrap();
        std::fs::write(outside.path().join(".hexagon/state.txt"), "host-state").unwrap();
        std::fs::write(outside.path().join("id_rsa"), "key").unwrap();
        std::fs::create_dir_all(outside.path().join(".ssh")).unwrap();
        std::fs::write(outside.path().join(".ssh/k"), "key").unwrap();
        std::fs::write(outside.path().join(".zsh_history"), "tok").unwrap();
        std::fs::write(outside.path().join("credentials.json"), "tok").unwrap();
        std::fs::write(outside.path().join("credentials.py"), "src").unwrap();
        std::fs::create_dir_all(repo.path().join(".hexagon")).unwrap();
        std::fs::write(repo.path().join(".hexagon/own.txt"), "own").unwrap();
        let run = |on: bool, script: String| {
            let _guard = crate::outside_read::test_override(on);
            let spec = spec_for(repo.path(), &[], false);
            let mut command = Command::new("/bin/sh");
            command.args(["-c", &script]).current_dir(repo.path());
            wrap_command(&mut command, &spec).unwrap().output().unwrap()
        };
        let ext = outside.path().canonicalize().unwrap();
        let ext = ext.to_string_lossy();
        let out = run(true, format!("cat '{ext}/doc.txt' .hexagon/own.txt"));
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.stdout, b"outside-docown");
        // 2026-10-26 评审：firmlink 别名曾绕过 `$HOME` 前缀锚定，库源码 credentials.py 须可读。
        let alias = format!("{}{ext}", crate::outside_read::DATA_VOLUME);
        let out = run(
            true,
            format!("cat '{alias}/doc.txt' '{ext}/credentials.py'"),
        );
        assert_eq!(
            out.stdout,
            b"outside-docsrc",
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        for denied in [
            format!("cat '{ext}/.hexagon/state.txt'"),
            format!("cat '{ext}/id_rsa'"),
            format!("cat '{ext}/.ssh/k'"),
            format!("cat '{alias}/.ssh/k'"),
            format!("cat '{ext}/.zsh_history'"),
            format!("cat '{ext}/credentials.json'"),
            format!("echo x > '{ext}/new.txt'"),
        ] {
            assert!(!run(true, denied.clone()).status.success(), "{denied}");
        }
        assert!(!run(false, format!("cat '{ext}/doc.txt'")).status.success());
        assert!(!outside.path().join("new.txt").exists());
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn gui_launch_path_can_find_installed_node() {
        if !Path::new("/opt/homebrew/bin/node").exists()
            && !Path::new("/usr/local/bin/node").exists()
        {
            return;
        }
        let repo = tempfile::tempdir().unwrap();
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", "command -v node && node --version"])
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .current_dir(repo.path());
        let out = wrap_command(&mut command, &spec_for(repo.path(), &[], false))
            .unwrap()
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "GUI launch could not find Node: {:?}",
            out
        );
    }

    #[test]
    #[cfg(target_os = "macos")]
    #[ignore = "requires installed Node and access to the public npm registry"]
    fn sandbox_node_can_verify_public_registry_tls() {
        let node = ["/opt/homebrew/bin/node", "/usr/local/bin/node"]
            .into_iter()
            .find(|path| Path::new(path).exists())
            .expect("installed Node");
        let repo = tempfile::tempdir().unwrap();
        let mut command = Command::new(node);
        // This reproduced UNABLE_TO_GET_ISSUER_CERT_LOCALLY before selecting
        // bundled public roots. Real TLS validation stays enabled.
        command.args(["-e", "const h=require('node:https'); const timer=setTimeout(()=>process.exit(2),15000); h.get('https://registry.npmjs.org/react',r=>{if(r.statusCode!==200)process.exitCode=1;r.resume();r.on('end',()=>clearTimeout(timer))}).on('error',e=>{console.error(e.code);clearTimeout(timer);process.exitCode=1})"])
            .current_dir(repo.path());
        let out = wrap_command(&mut command, &spec_for(repo.path(), &[], true))
            .unwrap()
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// e718 / R07 C2：每个普通子进程 profile 都拒读保留名
    /// `.hexagon/checkpoints`，`.hexagon` 其余状态照旧可读——真实
    /// sandbox-exec 探针，不只断言 profile 文本。终裁合同：profile 在
    /// pre-writer 状态（`.hexagon`/`checkpoints` 尚不存在）下生成，
    /// 目录出现前后 byte-for-byte 相同；逻辑拼写、canonical 拼写与
    /// 大小写变体均拒读字节。
    #[test]
    #[cfg(target_os = "macos")]
    fn checkpoint_backup_subtree_is_read_denied() {
        if !status().available {
            return;
        }
        let repo = tempfile::tempdir().unwrap();
        std::fs::write(repo.path().join("ok.txt"), "ordinary").unwrap();
        // Pre-writer 形态：`.hexagon` 尚不存在时取 profile。
        let spec = spec_for(repo.path(), &[], false);
        // 目录与字节在 profile 生成之后才出现——规则不因诞生而变化。
        std::fs::create_dir_all(repo.path().join(".hexagon/checkpoints")).unwrap();
        std::fs::write(
            repo.path().join(".hexagon/checkpoints/blob"),
            "synthetic-backup",
        )
        .unwrap();
        std::fs::write(repo.path().join(".hexagon/state-note.txt"), "own-state").unwrap();
        assert_eq!(
            spec,
            spec_for(repo.path(), &[], false),
            "profile must be identical before/after state subtree birth"
        );
        let run = |script: &str| {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", script]).current_dir(repo.path());
            wrap_command(&mut command, &spec).unwrap().output().unwrap()
        };
        assert_eq!(
            run("cat ok.txt .hexagon/state-note.txt").stdout,
            b"ordinaryown-state"
        );
        for denied in ["cat .hexagon/checkpoints/blob", "ls .hexagon/checkpoints"] {
            assert!(!run(denied).status.success(), "{denied}");
        }
        // Canonical spelling hits the same deny (macOS /var→/private/var).
        let canon = repo.path().canonicalize().unwrap();
        let denied = format!("cat '{}/.hexagon/checkpoints/blob'", canon.display());
        assert!(!run(&denied).status.success(), "{denied}");
        // 大小写变体经不分大小写 regex 同样被拒（默认卷语义）。
        assert!(!run("cat .HEXAGON/CHECKPOINTS/blob").status.success());
    }

    /// e718 终裁矩阵：fresh 无 `.hexagon` → 生成 S0；创建
    /// `.hexagon/write-locks/repository.lock` 与 `checkpoints` → 生成 S1，
    /// 必须 byte-for-byte 相同——write-lock 的普通创建不改变围栏输入。
    /// regex 与 canonical 逻辑字面各出现一次（排序去重生效）。
    #[test]
    fn fence_rules_survive_state_dir_birth_byte_for_byte() {
        let repo = tempfile::tempdir().unwrap();
        let rules = |r: &Path| {
            checkpoint_fence_input(r)
                .map(|f| checkpoint_fence_rules(&f))
                .unwrap()
        };
        let s0 = rules(repo.path());
        std::fs::create_dir_all(repo.path().join(".hexagon/write-locks")).unwrap();
        std::fs::write(repo.path().join(".hexagon/write-locks/repository.lock"), "").unwrap();
        let s1 = rules(repo.path());
        std::fs::create_dir_all(repo.path().join(".hexagon/checkpoints")).unwrap();
        let s2 = rules(repo.path());
        assert_eq!(s0, s1, "write-lock birth must not change the fence");
        assert_eq!(s1, s2, "checkpoints birth must not change the fence");
        assert_eq!(s0.matches("(deny file-read-data (regex").count(), 1);
        let canon = repo.path().canonicalize().unwrap();
        let literal = format!("(subpath \"{}\")", sbq(&canon.join(".hexagon/checkpoints")));
        assert_eq!(s0.matches(&literal).count(), 1, "dedupe broken:\n{s0}");
        // spec_for 整体同样稳定——红灯修复的核心保证。
        if status().available {
            assert_eq!(
                spec_for(repo.path(), &[], false),
                spec_for(repo.path(), &[], false)
            );
        }
    }

    /// e718 终裁矩阵：可解析 `.hexagon` alias 追加物理目标字面拒读且
    /// 重复生成稳定；dangling/loop/普通文件/歧义形态 fail-closed——
    /// 解析器 Err，shell 规格 Unavailable。
    #[test]
    fn fence_input_fail_closed_forms() {
        // 可解析 alias：物理目标进拒读，重复生成逐字节相同。
        let real = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(real.path().join("checkpoints")).unwrap();
        let outside = tempfile::tempdir().unwrap();
        let project = outside.path().join("project");
        std::fs::create_dir(&project).unwrap();
        std::os::unix::fs::symlink(real.path(), project.join(".hexagon")).unwrap();
        let rules = checkpoint_fence_input(&project)
            .map(|f| checkpoint_fence_rules(&f))
            .unwrap();
        let canon_real = real.path().canonicalize().unwrap();
        assert!(rules.contains(&format!(
            "(subpath \"{}\")",
            sbq(&canon_real.join("checkpoints"))
        )));
        assert_eq!(
            rules,
            checkpoint_fence_input(&project)
                .map(|f| checkpoint_fence_rules(&f))
                .unwrap()
        );
        // 歧义/失败形态：普通文件、dangling、loop、目标非目录、缺 repo——
        // 一律 Err；对应 shell 规格 Unavailable。
        for case in [
            "hexagon-is-file",
            "hexagon-dangling",
            "hexagon-to-file",
            "checkpoints-dangling",
            "checkpoints-is-file",
            "checkpoints-to-file",
        ] {
            let host = tempfile::tempdir().unwrap();
            let proj = host.path().join("p");
            std::fs::create_dir(&proj).unwrap();
            let hex = proj.join(".hexagon");
            match case {
                "hexagon-is-file" => std::fs::write(&hex, "x").unwrap(),
                "hexagon-dangling" => std::os::unix::fs::symlink(proj.join("gone"), &hex).unwrap(),
                "hexagon-to-file" => {
                    let f = proj.join("plain");
                    std::fs::write(&f, "x").unwrap();
                    std::os::unix::fs::symlink(&f, &hex).unwrap()
                }
                _ => {
                    std::fs::create_dir(&hex).unwrap();
                    let cp = hex.join("checkpoints");
                    match case {
                        "checkpoints-dangling" => {
                            std::os::unix::fs::symlink(hex.join("gone"), &cp).unwrap()
                        }
                        "checkpoints-is-file" => std::fs::write(&cp, "x").unwrap(),
                        "checkpoints-to-file" => {
                            let f = proj.join("plain");
                            std::fs::write(&f, "x").unwrap();
                            std::os::unix::fs::symlink(&f, &cp).unwrap()
                        }
                        _ => unreachable!(),
                    }
                }
            }
            assert!(
                checkpoint_fence_input(&proj).is_err(),
                "{case} must fail closed"
            );
        }
        assert!(checkpoint_fence_input(Path::new("/definitely/gone/hx-e718")).is_err());
        if status().available {
            let host = tempfile::tempdir().unwrap();
            let proj = host.path().join("p");
            std::fs::create_dir(&proj).unwrap();
            std::fs::write(proj.join(".hexagon"), "x").unwrap();
            assert_eq!(
                spec_for(&proj, &[], false),
                crate::sandbox::SandboxSpec::Unavailable
            );
        }
    }

    /// e718：`.hexagon` 本身是符号链接时，内核按解析后的真实路径裁决——
    /// 纯名字规则会漏，解析后的字面拒读必须兜住；重复生成稳定。
    #[test]
    #[cfg(target_os = "macos")]
    fn symlinked_state_dir_cannot_move_backup_past_the_fence() {
        if !status().available {
            return;
        }
        let real = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(real.path().join("checkpoints")).unwrap();
        std::fs::write(real.path().join("checkpoints/blob"), "synthetic-backup").unwrap();
        let outside = tempfile::tempdir().unwrap();
        let project = outside.path().join("project");
        std::fs::create_dir(&project).unwrap();
        std::os::unix::fs::symlink(real.path(), project.join(".hexagon")).unwrap();
        let spec = spec_for(&project, &[], false);
        let run = |script: String| {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", &script]).current_dir(&project);
            wrap_command(&mut command, &spec).unwrap().output().unwrap()
        };
        for target in [
            project.join(".hexagon/checkpoints/blob"),
            real.path().join("checkpoints/blob"),
        ] {
            let denied = format!("cat '{}'", target.display());
            assert!(!run(denied.clone()).status.success(), "{denied}");
        }
        // 可解析 alias 下重复生成逐字节相同。
        assert_eq!(spec, spec_for(&project, &[], false));
    }

    #[test]
    fn unavailable_never_returns_an_executable_command() {
        let mut command = Command::new("sh");
        command.args(["-c", "exit 0"]);
        assert!(wrap_command(&mut command, &SandboxSpec::Unavailable).is_err());
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn terminal_environment_does_not_forward_secret_variables() {
        let dir = tempfile::tempdir().unwrap();
        let spec = spec_for(dir.path(), &[], false);
        let mut command = Command::new("/bin/sh");
        command
            .args([
                "-c",
                "printf '%s' \"$HX_SYNTHETIC_SECRET\"; printf ordinary",
            ])
            .current_dir(dir.path())
            .env("HX_SYNTHETIC_SECRET", "SYNTHETIC_HOST_SECRET");
        let out = wrap_command(&mut command, &spec).unwrap().output().unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, b"ordinary");
    }

    proptest! {
        // reliability 02: a narrower declared scope cannot inherit a writable
        // ancestor (especially the system temp directory containing the repo).
        #[test]
        fn explicit_scope_has_no_writable_repo_ancestor(name in "[a-z]{1,12}") {
            let repo = Path::new("/private/tmp/project");
            let fence = CheckpointFence { canon: repo.to_path_buf(), physical: Default::default() };
            let profile = seatbelt_profile(repo, repo, &[format!("{name}/**")], false, false, &fence);
            for line in profile.lines().filter(|line| line.starts_with("(allow file-write*")) {
                prop_assert!(!line.contains("(subpath \"/private/tmp\")"));
                prop_assert!(!line.contains("(subpath \"/private/tmp/project\")"));
            }
        }
    }

    #[test]
    fn built_in_role_scopes_are_representable_by_the_sandbox() {
        // Live acceptance 2026-10-01: QA's **/*.test.* preset made every
        // terminal check unavailable. Presets must work without widening scope.
        for role in crate::presets::preset_roles().unwrap() {
            for glob in role.globs {
                assert!(
                    glob_write_prefix(Path::new("/repo"), &glob).is_some(),
                    "{} has an unsupported terminal scope: {glob}",
                    role.name
                );
            }
        }
    }

    #[test]
    fn glob_prefix_rejects_escapes() {
        let repo = Path::new("/r");
        assert_eq!(
            glob_write_prefix(repo, "src/**"),
            Some(PathBuf::from("/r/src"))
        );
        assert_eq!(glob_write_prefix(repo, "docs/a/*.md"), None);
        assert_eq!(glob_write_prefix(repo, "/abs/**"), None);
        assert_eq!(glob_write_prefix(repo, "../out/**"), None);
        assert_eq!(glob_write_prefix(repo, "**"), None);
    }

    /// macOS 实测门控（票 06 验收）：沙箱内 repo 写成功、$HOME 写被
    /// 内核拒。只在有 sandbox-exec 的机器上跑。
    #[test]
    #[cfg(target_os = "macos")]
    fn seatbelt_confines_writes() {
        if !status().available {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        let spec = spec_for(repo, &[], false);
        let inside = repo.join("ok.txt");
        let mut base = Command::new("sh");
        base.arg("-c")
            .arg(
                "echo hi > ok.txt; echo x > \"$HOME/sb_escape.txt\" 2>&1; echo code=$?; cat ok.txt",
            )
            .current_dir(repo);
        let out = wrap_command(&mut base, &spec).unwrap().output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(inside.exists(), "repo write blocked: {out:?}");
        assert!(
            stdout.contains("code=1"),
            "escape write not denied: {stdout}"
        );
        assert!(!Path::new(&format!("{}/sb_escape.txt", std::env::var("HOME").unwrap())).exists());
        // 关网探测：curl 应失败（不真发请求——连不存在的端口也是网络动作）
        let mut c2 = Command::new("sh");
        c2.arg("-c")
            .arg("nc -z -w1 127.0.0.1 1 2>/dev/null; echo net=$?")
            .current_dir(repo);
        let o2 = wrap_command(&mut c2, &spec).unwrap().output().unwrap();
        let s2 = String::from_utf8_lossy(&o2.stdout);
        assert!(!s2.contains("net=0"), "net open under net=false: {s2}");
    }
}
