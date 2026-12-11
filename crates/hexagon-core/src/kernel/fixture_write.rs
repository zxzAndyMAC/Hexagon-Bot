//! `fixture_write_file`：R1 竖切的确定性写副作用探针（R1-SPEC §2.2）。
//!
//! **它不是生产写工具替身**——`fs_write`/`fs_patch` 带 read-before-write
//! activation ledger、writeguard、materialization 等完整语义，明确排除在
//! 第一竖切之外（spec §2.3）。本夹具存在的唯一理由：给内核一条确定性的、
//! 授权后写副作用 + 崩溃后可 reconcile 的最小效应路径，断言可精确到字节。
//!
//! reconcile 三态纪律（spec §2.2 原文）：mismatched/missing/unreadable 都只能
//! 返回 `Unresolved`——missing 不是「未执行」的正证据，不得伪装成
//! `NotExecuted`（目标可能被外部移动/删除，或写到别处；缺席证明不了任何事）。

use crate::tools::{Reconciliation, RiskClass, Tool, ToolContext, ToolError};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// 文件 backed execution log（spec §5.1 oracle 第 3 级/§6.1）：每次成功执行
/// 追加一行 canonical JSON（action key/input digest/target digest）；进程死亡
/// 后不丢。log 必须放 project root 外的 harness instrumentation 目录——否则
/// 会改变模型可见项目文件面。它是测试 instrumentation，不是业务事实。
pub struct FixtureWriteFile {
    exec_log_path: PathBuf,
}

impl FixtureWriteFile {
    pub fn new(exec_log_path: PathBuf) -> Self {
        Self { exec_log_path }
    }

    /// spec §2.1 表的 exact write input（窄权限 grammar 的匹配基准）。
    pub fn golden_input() -> Value {
        json!({
            "path": "out.txt",
            "content": "fixture-write-v1\n",
            "expected_sha256": "87bec775b4e7ac0d92529df7de2d14270d9124c8eb9c85cec8ce51ad986c4dfc",
            "expected_byte_len": 17
        })
    }

    fn validated_input(input: &Value) -> Result<(&str, &str, &str, u64), ToolError> {
        let path = input["path"]
            .as_str()
            .ok_or_else(|| ToolError::BadInput("path must be a string".into()))?;
        let content = input["content"]
            .as_str()
            .ok_or_else(|| ToolError::BadInput("content must be a string".into()))?;
        let expected_sha = input["expected_sha256"]
            .as_str()
            .ok_or_else(|| ToolError::BadInput("expected_sha256 must be a string".into()))?;
        let expected_len = input["expected_byte_len"]
            .as_u64()
            .ok_or_else(|| ToolError::BadInput("expected_byte_len must be an integer".into()))?;
        Ok((path, content, expected_sha, expected_len))
    }

    /// deterministic success output（spec §2.1：raw `Value`，不是 render 字符串）。
    /// golden input 下逐字节等于 spec 表；其它输入同一形状派生。
    fn success_output(path: &str, bytes: u64, sha256: &str) -> Value {
        json!({"written": path, "bytes": bytes, "sha256": sha256})
    }

    /// canonical JSON evidence 串（spec §2.2：reconcile evidence 形态）。
    fn evidence(target_state: &str, sha256: Option<&str>, byte_len: Option<u64>) -> String {
        let v = match (sha256, byte_len) {
            (Some(s), Some(l)) => json!({"target_state": target_state, "sha256": s, "byte_len": l}),
            _ => json!({"target_state": target_state}),
        };
        crate::kernel::canon::canonical_string(&v).expect("evidence atoms are canonical")
    }

    /// repo 边界解析：repo-relative 单文件，canonicalize 后必须仍在 root 内。
    /// fixture root 先 canonicalize 再比较（spec §5.3 纪律：macOS /tmp symlink）。
    fn resolve_target(repo_root: &Path, rel: &str) -> Result<PathBuf, ToolError> {
        if rel.is_empty() || rel.starts_with('/') || rel.contains('\\') {
            return Err(ToolError::BadInput(format!("bad fixture path: {rel}")));
        }
        let parts: Vec<&str> = rel.split('/').collect();
        if parts
            .iter()
            .any(|p| p.is_empty() || *p == "." || *p == "..")
        {
            return Err(ToolError::BadInput(format!("bad fixture path: {rel}")));
        }
        let root_canon = repo_root
            .canonicalize()
            .unwrap_or_else(|_| repo_root.to_path_buf());
        let target = root_canon.join(rel);
        // 目标可能尚不存在（golden 就是首次写）：canonicalize 父目录后重拼文件名。
        let parent = target
            .parent()
            .ok_or_else(|| ToolError::BadInput("no parent".into()))?;
        let parent_canon = parent
            .canonicalize()
            .unwrap_or_else(|_| parent.to_path_buf());
        if !parent_canon.starts_with(&root_canon) {
            return Err(ToolError::PathEscape(rel.into()));
        }
        let file_name = target
            .file_name()
            .ok_or_else(|| ToolError::BadInput("no file name".into()))?;
        Ok(parent_canon.join(file_name))
    }
}

impl Tool for FixtureWriteFile {
    fn name(&self) -> &str {
        "fixture_write_file"
    }

    fn description(&self) -> &str {
        "R1 kernel shadow fixture probe: write exact bytes to one repo-relative file. Not a production write tool."
    }

    fn input_schema(&self) -> Value {
        json!({"type":"object","properties":{
            "path":{"type":"string","description":"repo-relative target file"},
            "content":{"type":"string","description":"exact bytes to write"},
            "expected_sha256":{"type":"string","description":"sha256 of content, lowercase hex"},
            "expected_byte_len":{"type":"integer","description":"byte length of content"}},
            "required":["path","content","expected_sha256","expected_byte_len"]})
    }

    /// 测试-only 的上界分类（spec §2.2 原文义务）：`WriteLocal` 在现行默认
    /// 权限层会放行，无法构造 MISS-REC-REV1-01 的 permission wait——本夹具
    /// 必须落 `Exec` 才能走进 ask 路径。**不得把它解释成「所有本地写都是
    /// Exec」**；真实写工具的风险分类是 R2 迁移时按语义重新裁决的事。
    fn risk(&self) -> RiskClass {
        RiskClass::Exec
    }

    fn write_targets(&self, input: &Value) -> Result<Vec<String>, ToolError> {
        let (path, _, _, _) = Self::validated_input(input)?;
        Ok(vec![path.to_string()])
    }

    /// 校验 expected sha256/byte length 与 content 自洽 + fixture 目录边界
    /// （spec §2.2）。声明的 postcondition 必须就是 content 的真实 digest——
    /// 不一致的 input 是坏 fixture，不是可执行动作。
    fn precondition(&self, input: &Value, ctx: &ToolContext) -> Result<(), ToolError> {
        let (path, content, expected_sha, expected_len) = Self::validated_input(input)?;
        let actual_sha = crate::kernel::canon::sha256_hex(content.as_bytes());
        if actual_sha != expected_sha {
            return Err(ToolError::BadInput(format!(
                "expected_sha256 does not match content: declared {expected_sha}, actual {actual_sha}"
            )));
        }
        if content.len() as u64 != expected_len {
            return Err(ToolError::BadInput(format!(
                "expected_byte_len does not match content: declared {expected_len}, actual {}",
                content.len()
            )));
        }
        Self::resolve_target(&ctx.repo_root, path)?;
        Ok(())
    }

    /// `None`（spec §2.2 原文义务）：本地文件写没有外部 provider dedup 通道，
    /// kernel 的 exactly-once 不得伪装成 tool 级幂等合同；恢复安全来自
    /// start witness + reconcile evidence，而非盲重试。
    fn idempotency_contract(&self) -> Option<crate::tools::IdempotencyContract> {
        None
    }

    fn exec(
        &self,
        _db: &crate::db::Db,
        input: &Value,
        ctx: &ToolContext,
    ) -> Result<Value, ToolError> {
        // 本工具不得写 SQLite（spec §2.2）——`_db` 形参保留 trait 签名，永不使用。
        let (path, content, _, _) = Self::validated_input(input)?;
        self.precondition(input, ctx)?;
        let target = Self::resolve_target(&ctx.repo_root, path)?;
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&target, content.as_bytes())?;
        let sha = crate::kernel::canon::sha256_hex(content.as_bytes());
        // 文件 backed execution log：append-only，一行一执行。
        if let Some(parent) = self.exec_log_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let line = crate::kernel::canon::canonical_string(&json!({
            "action_key": ctx.action_key,
            "input_sha256": crate::kernel::canon::digest_canon(input)
                .unwrap_or_else(|_| "uncanonicalizable".into()),
            "target": path,
            "target_sha256": sha,
            "byte_len": content.len() as u64,
        }))
        .expect("log atoms are canonical");
        use std::io::Write as _;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.exec_log_path)?;
        writeln!(f, "{line}")?;
        Ok(Self::success_output(path, content.len() as u64, &sha))
    }

    fn supports_reconcile(&self) -> bool {
        true
    }

    /// 只读 postcondition 检查，绝不重执行（trait 合同）。三态不扩 enum。
    fn reconcile(
        &self,
        _db: &crate::db::Db,
        input: &Value,
        ctx: &ToolContext,
        _action_id: &str,
    ) -> Result<Reconciliation, ToolError> {
        let (path, _, expected_sha, expected_len) = Self::validated_input(input)?;
        let target = Self::resolve_target(&ctx.repo_root, path)?;
        let observed = std::fs::read(&target)
            .ok()
            .map(|bytes| (crate::kernel::canon::sha256_hex(&bytes), bytes.len() as u64));
        match observed {
            Some((sha, len)) if sha == expected_sha && len == expected_len => {
                Ok(Reconciliation::Succeeded {
                    output: Self::success_output(path, len, &sha),
                    evidence: Self::evidence("matches", Some(&sha), Some(len)),
                })
            }
            Some((sha, len)) => Ok(Reconciliation::Unresolved {
                evidence: Self::evidence("mismatched", Some(&sha), Some(len)),
            }),
            None => {
                // missing 与 unreadable 都不区分：两者同样不证明任何事。
                let state = if target.exists() {
                    "unreadable"
                } else {
                    "missing"
                };
                Ok(Reconciliation::Unresolved {
                    evidence: Self::evidence(state, None, None),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(root: &Path) -> ToolContext {
        ToolContext {
            repo_root: root.to_path_buf(),
            ..Default::default()
        }
    }

    fn tool(dir: &Path) -> FixtureWriteFile {
        FixtureWriteFile::new(dir.join("fixture_exec.log"))
    }

    #[test]
    fn golden_input_matches_spec_constants() {
        let input = FixtureWriteFile::golden_input();
        let (_, content, sha, len) = FixtureWriteFile::validated_input(&input).unwrap();
        assert_eq!(content, "fixture-write-v1\n");
        assert_eq!(
            sha,
            "87bec775b4e7ac0d92529df7de2d14270d9124c8eb9c85cec8ce51ad986c4dfc"
        );
        assert_eq!(len, 17);
    }

    #[test]
    fn risk_is_exec_with_provenance() {
        assert_eq!(tool(Path::new("/tmp")).risk(), RiskClass::Exec);
    }

    #[test]
    fn exec_writes_exact_bytes_and_logs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("proj");
        std::fs::create_dir_all(&root).unwrap();
        let instrumentation = dir.path().join("instr");
        let db = crate::db::Db::open_in_memory().unwrap();
        let t = tool(&instrumentation);
        let input = FixtureWriteFile::golden_input();
        t.precondition(&input, &ctx(&root)).unwrap();
        let out = t.exec(&db, &input, &ctx(&root)).unwrap();
        assert_eq!(
            out,
            json!({"written":"out.txt","bytes":17,"sha256":"87bec775b4e7ac0d92529df7de2d14270d9124c8eb9c85cec8ce51ad986c4dfc"})
        );
        assert_eq!(
            std::fs::read(root.join("out.txt")).unwrap(),
            b"fixture-write-v1\n"
        );
        let log = std::fs::read_to_string(instrumentation.join("fixture_exec.log")).unwrap();
        assert_eq!(log.lines().count(), 1);
        assert!(log.contains("out.txt"));
    }

    #[test]
    fn precondition_rejects_inconsistent_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let t = tool(dir.path());
        let mut input = FixtureWriteFile::golden_input();
        input["expected_sha256"] = json!("00");
        assert!(t.precondition(&input, &ctx(dir.path())).is_err());
        let mut input = FixtureWriteFile::golden_input();
        input["expected_byte_len"] = json!(18);
        assert!(t.precondition(&input, &ctx(dir.path())).is_err());
    }

    #[test]
    fn path_escape_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("proj");
        std::fs::create_dir_all(&root).unwrap();
        let t = tool(dir.path());
        for bad in ["../x.txt", "/abs.txt", "a/../b.txt", ""] {
            let mut input = FixtureWriteFile::golden_input();
            input["path"] = json!(bad);
            assert!(
                t.precondition(&input, &ctx(&root)).is_err(),
                "path {bad} must be rejected"
            );
        }
    }

    #[test]
    fn reconcile_three_states() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("proj");
        std::fs::create_dir_all(&root).unwrap();
        let db = crate::db::Db::open_in_memory().unwrap();
        let t = tool(dir.path());
        let input = FixtureWriteFile::golden_input();
        // missing → Unresolved（绝不 NotExecuted）。
        match t.reconcile(&db, &input, &ctx(&root), "a1").unwrap() {
            Reconciliation::Unresolved { evidence } => assert!(evidence.contains("missing")),
            other => panic!("expected unresolved, got {other:?}"),
        }
        // bytes 匹配 → Succeeded，output 是 deterministic success shape。
        std::fs::write(root.join("out.txt"), b"fixture-write-v1\n").unwrap();
        match t.reconcile(&db, &input, &ctx(&root), "a1").unwrap() {
            Reconciliation::Succeeded { output, evidence } => {
                assert_eq!(output["bytes"], 17);
                assert!(evidence.contains("matches"));
            }
            other => panic!("expected succeeded, got {other:?}"),
        }
        // mismatch → Unresolved。
        std::fs::write(root.join("out.txt"), b"tampered\n").unwrap();
        match t.reconcile(&db, &input, &ctx(&root), "a1").unwrap() {
            Reconciliation::Unresolved { evidence } => assert!(evidence.contains("mismatched")),
            other => panic!("expected unresolved, got {other:?}"),
        }
    }

    #[test]
    fn no_idempotency_contract() {
        assert!(tool(Path::new("/tmp")).idempotency_contract().is_none());
    }

    #[test]
    fn write_targets_single_repo_relative() {
        let targets = tool(Path::new("/tmp"))
            .write_targets(&FixtureWriteFile::golden_input())
            .unwrap();
        assert_eq!(targets, vec!["out.txt".to_string()]);
    }
}
