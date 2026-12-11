//! canonical vertical fixture builder（R1-SPEC §2.1）——golden/crash harness 的
//! 静态地基。test-only：它不是生产项目模板，是验收夹具。
//!
//! 纪律（spec 原文）：
//! - 文件 backed 临时项目目录，不用 `:memory:`；
//! - `seed.txt`/`tail.txt` 是测试代码内常量；目标写文件初始不存在；
//! - fixture root 必须先 `canonicalize()` 再派生一切前缀比较——macOS `/tmp`
//!   是 `/private/tmp` 的 symlink，词法比较会误判逃逸/偷渡（spec §5.3）；
//! - root 不含 `AGENTS.md`/`CLAUDE.md`/`.hexagon/skills` 内容；
//! - ids 不允许成为漂移豁免项：project_id=`p_kernel_r1`、agent_id=`a0`。

use std::path::PathBuf;

pub use super::FIXTURE_AGENT_ID;
pub use super::FIXTURE_PROJECT_ID;
pub const FIXTURE_ROLE: &str = "builder";
pub use super::FIXTURE_INSTRUCTION;
pub const SEED_BYTES: &[u8] = b"seed-v1\n";
pub const TAIL_BYTES: &[u8] = b"tail-canary-v1\n";
pub use super::FINAL_TEXT;
pub use super::SEED_SHA256;
pub use super::TAIL_SHA256;
pub use super::WRITE_TARGET_REL;
pub const TOOL_CALL_READ_SEED: &str = "call_read_seed";
pub const TOOL_CALL_WRITE_OUT: &str = "call_write_out";
pub const TOOL_CALL_READ_TAIL: &str = "call_read_tail";

/// 一份 fixture 副本的磁盘布局。`root` 已 canonicalize；`instrumentation`
/// 在 root 之外（exec/provider log 不得改变模型可见项目文件面，spec §5.1）。
pub struct FixtureLayout {
    /// 持有 tempdir 句柄——drop 即清理；拷贝语义不开放（每副本独立）。
    /// attach（crash child 跨进程重建路径面）时没有所有权——None。
    _guard: Option<tempfile::TempDir>,
    pub root: PathBuf,
    pub instrumentation: PathBuf,
}

impl FixtureLayout {
    /// 建一份干净副本：seed/tail 落盘、out.txt 缺席、无 extra 内容面。
    pub fn build() -> std::io::Result<Self> {
        Self::build_in(None)
    }

    /// latency gate 专用：显式指定父目录——外接盘是构建产物纪律
    /// （CARGO_TARGET_DIR 19Gi），不是机器基准存储；fixture db 很小，
    /// commit latency 必须测机器内置盘否则测的是 USB 总线不是内核
    /// 写路径（artifact 注明机器与盘）。
    pub fn build_internal_tmp() -> std::io::Result<Self> {
        Self::build_in(Some(std::path::Path::new("/tmp")))
    }

    fn build_in(parent: Option<&std::path::Path>) -> std::io::Result<Self> {
        let guard = match parent {
            Some(p) => tempfile::tempdir_in(p)?,
            None => tempfile::tempdir()?,
        };
        let root = guard.path().join("project");
        let instrumentation = guard.path().join("instrumentation");
        std::fs::create_dir_all(&root)?;
        std::fs::create_dir_all(&instrumentation)?;
        std::fs::write(root.join("seed.txt"), SEED_BYTES)?;
        std::fs::write(root.join("tail.txt"), TAIL_BYTES)?;
        let root = root.canonicalize()?;
        let instrumentation = instrumentation.canonicalize()?;
        let layout = Self {
            _guard: Some(guard),
            root,
            instrumentation,
        };
        layout.assert_clean();
        Ok(layout)
    }

    /// fixture 静态前置的自证（spec §2.1/§5.5 case 1 纪律：把假设变成实测）。
    /// 任一条不满足 = fixture invalid，harness 必须 fail fast。
    pub fn assert_clean(&self) {
        assert_eq!(
            std::fs::read(self.root.join("seed.txt")).expect("seed.txt must exist"),
            SEED_BYTES
        );
        assert_eq!(
            std::fs::read(self.root.join("tail.txt")).expect("tail.txt must exist"),
            TAIL_BYTES
        );
        assert!(
            !self.root.join(WRITE_TARGET_REL).exists(),
            "write target must be absent initially"
        );
        for forbidden in ["AGENTS.md", "CLAUDE.md", ".hexagon/skills"] {
            assert!(
                !self.root.join(forbidden).exists(),
                "fixture root must not contain {forbidden}"
            );
        }
        // instrumentation 必须在 root 之外。
        assert!(
            !self.instrumentation.starts_with(&self.root),
            "instrumentation must live outside the project root"
        );
    }

    /// crash child 的路径面重建（spec §6.1：parent/child 只共享文件
    /// 系统）。instrumentation 是 root 的 sibling——build() 的布局约定。
    pub fn attach(root: PathBuf) -> Self {
        let root = root.canonicalize().unwrap_or(root);
        let instrumentation = root
            .parent()
            .expect("fixture root has parent")
            .join("instrumentation")
            .canonicalize()
            .unwrap_or_else(|_| root.parent().unwrap().join("instrumentation"));
        Self {
            _guard: None,
            root,
            instrumentation,
        }
    }

    pub fn exec_log_path(&self) -> PathBuf {
        self.instrumentation.join("fixture_exec.log")
    }

    pub fn token_log_path(&self) -> PathBuf {
        self.instrumentation.join("lease_tokens.jsonl")
    }

    pub fn crash_file_path(&self) -> PathBuf {
        self.instrumentation.join("crash_arm.txt")
    }

    pub fn provider_log_path(&self) -> PathBuf {
        self.instrumentation.join("provider_calls.jsonl")
    }

    /// spec §5.5 case 1：write 执行后断言 target digest 与 expected 一致——
    /// 「permission 到 decision 间无外部改动」从假设变成实测。
    pub fn assert_target_digest(&self) {
        let bytes =
            std::fs::read(self.root.join(WRITE_TARGET_REL)).expect("target must exist after write");
        assert_eq!(
            crate::kernel::canon::sha256_hex(&bytes),
            crate::kernel::fixture_write::FixtureWriteFile::golden_input()["expected_sha256"]
                .as_str()
                .unwrap()
        );
        assert_eq!(bytes.len() as u64, 17);
    }

    /// spec §2.1 前置 evidence（ConfigureKernel payload 的 harness 收集面）：
    /// seed/tail sha256、target absent。digest 全走 canon，不手拼。
    pub fn precondition_evidence(&self) -> serde_json::Value {
        serde_json::json!({
            "seed_sha256": SEED_SHA256,
            "tail_sha256": TAIL_SHA256,
            "write_target_absent": !self.root.join(WRITE_TARGET_REL).exists(),
            "fixture_root": self.root.to_string_lossy(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_is_clean_and_canonical() {
        let layout = FixtureLayout::build().unwrap();
        assert!(layout.root.is_absolute());
        // canonicalize 纪律：root 不得含 symlink 词法段（macOS /tmp→/private/tmp）。
        assert_eq!(
            layout.root.clone(),
            layout.root.canonicalize().unwrap(),
            "root must already be canonical"
        );
        assert!(layout.exec_log_path().starts_with(&layout.instrumentation));
        assert!(!layout.exec_log_path().starts_with(&layout.root));
        let evidence = layout.precondition_evidence();
        assert_eq!(evidence["write_target_absent"], serde_json::json!(true));
        assert_eq!(evidence["seed_sha256"].as_str().unwrap(), SEED_SHA256);
    }

    #[test]
    fn constants_match_spec_table() {
        assert_eq!(crate::kernel::canon::sha256_hex(SEED_BYTES), SEED_SHA256);
        assert_eq!(crate::kernel::canon::sha256_hex(TAIL_BYTES), TAIL_SHA256);
        assert_eq!(SEED_BYTES.len(), 8);
        assert_eq!(TAIL_BYTES.len(), 15);
    }
}
