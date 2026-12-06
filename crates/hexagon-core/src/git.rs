//! git 管道（票 14）：短生命周期 `git` CLI 子进程，无常驻。
//!
//! - 项目工作全在工作分支（`projects.work_branch`，默认 hexagon/work）；
//! - 本地落地 = 工作分支合入基线，双闸：盖章点全过（无 waiting_stamp /
//!   未决 stamp 问题）+ 安全网必问（`git_baseline_merge` 天生安全网，永不记忆）；
//! - **指针回拨不动 git**：rewind 只改 stage_runs，代码回滚是独立显式操作。

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{json, Value};

use crate::db::Db;
use crate::tools::{Tool, ToolContext, ToolError};

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("git {0}: {1}")]
    Cli(String, String),
    #[error("not a git repo: {0}")]
    NotRepo(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeEntry {
    pub path: PathBuf,
    pub head: String,
}

/// 跑一次 git，成功返回 stdout。失败带 stderr 报错。
pub fn run(repo: &Path, args: &[&str]) -> Result<String, GitError> {
    log::debug!(
        "git -C {:?} {}",
        repo.file_name().unwrap_or_default(),
        args.join(" ")
    );
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        log::warn!("git {} failed: {err}", args.join(" "));
        Err(GitError::Cli(args.join(" "), err))
    }
}

pub fn is_repo(repo: &Path) -> bool {
    run(repo, &["rev-parse", "--git-dir"]).is_ok()
}

/// 初始化仓库（项目向导「无 git 确认初始化」的核侧入口）。
pub fn init(repo: &Path, baseline: &str) -> Result<(), GitError> {
    init_metadata(repo, baseline)?;
    // 空树首提交，让工作分支/合并有基点
    run(
        repo,
        &["commit", "--allow-empty", "-m", "chore: hexagon init"],
    )?;
    Ok(())
}

/// SPEC-18 §8/§13.1-3：导入路径的显式 git init 只建 `.git` 元数据与初始分支，
/// 不 add、不 commit、不清理。新建项目仍走 `init` 的空树首提交；导入不能借用它，
/// 否则一次未经确认的 commit 会改写用户仓库历史。分支名先交给 git 自己的
/// check-ref-format 判定，失败则不开始 init（半初始化比显式拒绝更难解释）。
pub fn init_metadata(repo: &Path, baseline: &str) -> Result<(), GitError> {
    run(repo, &["check-ref-format", "--branch", baseline])?;
    run(repo, &["init", "-b", baseline])?;
    Ok(())
}

/// 确保工作分支存在并切上去。
pub fn ensure_work_branch(repo: &Path, branch: &str) -> Result<(), GitError> {
    if run(repo, &["rev-parse", "--verify", branch]).is_err() {
        run(repo, &["checkout", "-b", branch])?;
    } else {
        run(repo, &["checkout", branch])?;
    }
    Ok(())
}

/// 脏树检测：有未暂存/未提交内容即 true。
pub fn is_dirty(repo: &Path) -> bool {
    run(repo, &["status", "--porcelain"])
        .map(|s| !s.is_empty())
        .unwrap_or(false)
}

/// 全量提交（产物与代码随仓入库）。无变更返回 false。
pub fn commit_all(repo: &Path, msg: &str) -> Result<bool, GitError> {
    run(repo, &["add", "-A"])?;
    if run(repo, &["diff", "--cached", "--quiet"]).is_ok() {
        return Ok(false);
    }
    run(
        repo,
        &[
            "-c",
            "user.name=hexagon-bot",
            "-c",
            "user.email=bot@hexagon.local",
            "commit",
            "-m",
            msg,
        ],
    )?;
    Ok(true)
}

pub fn head(repo: &Path) -> Result<String, GitError> {
    run(repo, &["rev-parse", "HEAD"])
}

/// Return the repository root reported by git, then canonicalize it so a
/// symlinked project cannot bind a worktree to a different identity.
pub fn canonical_root(repo: &Path) -> Result<PathBuf, GitError> {
    let root = run(repo, &["rev-parse", "--show-toplevel"])?;
    Ok(PathBuf::from(root).canonicalize()?)
}

/// Canonicalize a worktree path before it exists by resolving its nearest
/// existing ancestor, so a symlinked parent cannot create a second binding
/// identity. Missing components are appended verbatim (git creates them on
/// add); `.`/`..` in the missing part is refused because it could not be
/// resolved against the real filesystem. Golden path 2026-10-13: requiring the
/// direct parent to exist refused the UI's default `<project>-worktrees/<id>`.
pub fn canonical_worktree_path(path: &Path) -> Result<PathBuf, GitError> {
    if path.exists() {
        return Ok(path.canonicalize()?);
    }
    let invalid =
        |why: &str| GitError::Cli("worktree path".into(), format!("{why}: {}", path.display()));
    if path.file_name().is_none() {
        return Err(invalid("worktree path has no final component"));
    }
    let mut missing = Vec::new();
    let mut ancestor = path;
    while !ancestor.exists() {
        match ancestor.components().next_back() {
            Some(std::path::Component::Normal(name)) => missing.push(name.to_owned()),
            _ => return Err(invalid("worktree path has an unresolvable component")),
        }
        ancestor = ancestor
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
    }
    let mut resolved = ancestor.canonicalize()?;
    for name in missing.iter().rev() {
        resolved.push(name);
    }
    Ok(resolved)
}

pub fn baseline_commit(repo: &Path, baseline: &str) -> Result<String, GitError> {
    run(repo, &["rev-parse", &format!("{baseline}^{{commit}}")])
}

/// List registered worktrees and their checked-out commit. The porcelain
/// format is stable and avoids trusting a path merely because it exists.
pub fn worktree_list(repo: &Path) -> Result<Vec<WorktreeEntry>, GitError> {
    let output = run(repo, &["worktree", "list", "--porcelain"])?;
    let mut entries = Vec::new();
    let mut path = None;
    let mut commit = None;
    for line in output.lines() {
        if let Some(value) = line.strip_prefix("worktree ") {
            if let (Some(path), Some(head)) = (path.take(), commit.take()) {
                entries.push(WorktreeEntry { path, head });
            }
            path = Some(PathBuf::from(value));
        } else if let Some(value) = line.strip_prefix("HEAD ") {
            commit = Some(value.to_string());
        }
    }
    if let (Some(path), Some(head)) = (path, commit) {
        entries.push(WorktreeEntry { path, head });
    }
    Ok(entries)
}

pub fn worktree_registered(repo: &Path, path: &Path) -> Result<Option<WorktreeEntry>, GitError> {
    let expected = canonical_worktree_path(path)?;
    Ok(worktree_list(repo)?.into_iter().find(|entry| {
        entry
            .path
            .canonicalize()
            .unwrap_or_else(|_| entry.path.clone())
            == expected
    }))
}

pub fn worktree_add(repo: &Path, path: &Path, commit: &str) -> Result<(), GitError> {
    if path.exists() {
        return Err(GitError::Cli(
            "worktree add".into(),
            format!("worktree path already exists: {}", path.display()),
        ));
    }
    let path_text = path.to_string_lossy().to_string();
    run(repo, &["worktree", "add", "--detach", &path_text, commit])?;
    Ok(())
}

/// Fail-closed cleanliness for deletion: unlike `is_dirty`, a failed
/// `git status` is an error, never "clean" (Wayfinder-07 Addendum A review,
/// 2026-10-12: the earlier `is_dirty` gate let an unreadable tree be removed).
pub fn worktree_clean(path: &Path) -> Result<bool, GitError> {
    Ok(run(path, &["status", "--porcelain", "--untracked-files=all"])?.is_empty())
}

/// Remove a clean registered worktree. No `--force`: git's own refusal of
/// modified or untracked content is a second fail-closed layer under ours.
pub fn worktree_remove(repo: &Path, path: &Path) -> Result<(), GitError> {
    if path.exists() && !worktree_clean(path)? {
        return Err(GitError::Cli(
            "worktree remove".into(),
            format!(
                "worktree has uncommitted or untracked files: {}",
                path.display()
            ),
        ));
    }
    let path_text = path.to_string_lossy().to_string();
    run(repo, &["worktree", "remove", &path_text])?;
    Ok(())
}

/// Physical writes require a proof sealed to this exact session/path/baseline.
/// The generic metadata-only proof is intentionally rejected here.
pub fn worktree_add_verified(
    repo: &Path,
    path: &Path,
    commit: &str,
    session_id: &str,
    proof: &crate::session_host::PermissionRecheck,
) -> Result<(), GitError> {
    let root = canonical_root(repo)?;
    let path = canonical_worktree_path(path)?;
    if !proof.permits_worktree(
        "worktree_create",
        session_id,
        &root.to_string_lossy(),
        &path.to_string_lossy(),
        commit,
    ) {
        return Err(GitError::Cli(
            "worktree add".into(),
            "operation-bound permission proof required".into(),
        ));
    }
    worktree_add(&root, &path, commit)
}

/// Physical deletes require a proof sealed to this exact session/path/baseline.
pub fn worktree_remove_verified(
    repo: &Path,
    path: &Path,
    commit: &str,
    session_id: &str,
    proof: &crate::session_host::PermissionRecheck,
) -> Result<(), GitError> {
    let root = canonical_root(repo)?;
    let path = canonical_worktree_path(path)?;
    if !proof.permits_worktree(
        "worktree_cleanup",
        session_id,
        &root.to_string_lossy(),
        &path.to_string_lossy(),
        commit,
    ) {
        return Err(GitError::Cli(
            "worktree remove".into(),
            "operation-bound permission proof required".into(),
        ));
    }
    worktree_remove(&root, &path)
}

/// Undo this card's own create when its post-create verification or the
/// metadata write failed. It accepts only the create proof of the same card,
/// path and commit, and only a clean tree still at that commit; anything else
/// is left for explicit cleanup rather than deleted on a guess.
pub fn worktree_rollback_created(
    repo: &Path,
    path: &Path,
    commit: &str,
    session_id: &str,
    proof: &crate::session_host::PermissionRecheck,
) -> Result<(), GitError> {
    let root = canonical_root(repo)?;
    let path = canonical_worktree_path(path)?;
    if !proof.permits_worktree(
        "worktree_create",
        session_id,
        &root.to_string_lossy(),
        &path.to_string_lossy(),
        commit,
    ) {
        return Err(GitError::Cli(
            "worktree rollback".into(),
            "operation-bound permission proof required".into(),
        ));
    }
    match worktree_registered(&root, &path)? {
        Some(entry) if entry.head == commit => worktree_remove(&root, &path),
        _ => Err(GitError::Cli(
            "worktree rollback".into(),
            "worktree no longer matches this create; explicit cleanup required".into(),
        )),
    }
}

/// 探测基线分支：main > master > 当前分支。
pub fn baseline_branch(repo: &Path) -> Result<String, GitError> {
    for cand in ["main", "master"] {
        if run(repo, &["rev-parse", "--verify", cand]).is_ok() {
            return Ok(cand.into());
        }
    }
    run(repo, &["branch", "--show-current"])
}

/// 本地落地：工作分支 --no-ff 合入基线，随后切回工作分支。
pub fn land(repo: &Path, work: &str, baseline: &str) -> Result<String, GitError> {
    run(repo, &["checkout", baseline])?;
    let r = run(
        repo,
        &[
            "merge",
            "--no-ff",
            "-m",
            "hexagon: stage baseline merge",
            work,
        ],
    );
    let _ = run(repo, &["checkout", work]); // 无论成败都回工作分支
    r
}

/// `git_baseline_merge` 工具：安全网必问（permissions::is_safety_net 已挂），
/// exec 内再查盖章闸——有阶段在 waiting_stamp 或存在未决 stamp 问题即拒执行。
pub struct GitBaselineMerge;

impl Tool for GitBaselineMerge {
    fn name(&self) -> &str {
        "git_baseline_merge"
    }
    fn description(&self) -> &str {
        r#"Merge the work branch into the baseline branch. In the fast lane this is final acceptance: it always needs the owner's stamp and raises a pending card.
- Use when: the owner has asked you to merge the finished work into the baseline.
- Do not use: to commit or push work in progress (use bash with git).
- Errors: without the owner's stamp the merge is refused; do not retry — tell the owner the work is ready for final acceptance."#
    }
    fn input_schema(&self) -> Value {
        json!({"type":"object","properties":{"baseline":{"type":"string","description":"baseline branch name (optional)"}}})
    }
    fn exec(&self, db: &Db, _input: &Value, ctx: &ToolContext) -> Result<Value, ToolError> {
        // 票 02：快速通道的合入基线是最终验收。判定恒为不自动合入。
        // 今天能进 exec 只因负责人批准了安全网（票 03 之前不会按档 Allow）。
        // 若判定被改成自动通过，这里拒绝——false positive 是未审合入。
        // 被否决：在权限层按 execution_rank 放行本工具。那会把安全网和这道门绑在一起。
        let rank = crate::autonomy::rank(db, &ctx.project_id)?;
        let mode: String = db.conn().query_row(
            "SELECT mode FROM projects WHERE id=?1",
            [&ctx.project_id],
            |r| r.get(0),
        )?;
        if mode == "fastpath" && crate::stampgate::may_auto_fastpath_merge(rank) {
            return Err(ToolError::Exec(
                "fastpath baseline merge is final acceptance and does not auto-merge".into(),
            ));
        }
        // 盖章闸：任何 waiting_stamp 阶段或未决 stamp 问题都挡住合入
        let waiting: i64 = db.conn().query_row(
            "SELECT COUNT(*) FROM stage_runs WHERE project_id=?1 AND state='waiting_stamp'",
            [&ctx.project_id],
            |r| r.get(0),
        )?;
        let blocked = waiting
            + crate::cards::count_queued(db, &ctx.project_id, Some(crate::cards::CardKind::Stamp))?;
        if blocked > 0 {
            return Err(ToolError::Exec(
                "baseline merge blocked: stamp gate not cleared".into(),
            ));
        }
        let work: String = db.conn().query_row(
            "SELECT work_branch FROM projects WHERE id=?1",
            [&ctx.project_id],
            |r| r.get(0),
        )?;
        let baseline =
            baseline_branch(&ctx.repo_root).map_err(|e| ToolError::Exec(e.to_string()))?;
        // 先落一次工作分支提交，保证未提交产物随合入入库
        commit_all(&ctx.repo_root, "hexagon: work in progress")
            .map_err(|e| ToolError::Exec(e.to_string()))?;
        land(&ctx.repo_root, &work, &baseline).map_err(|e| ToolError::Exec(e.to_string()))?;
        db.append_event(
            &ctx.project_id,
            crate::trace::EventKind::BaselineMerged,
            json!({"baseline": baseline, "work": work}),
            Some(&ctx.agent_id),
            ctx.stage_run_id.as_deref(),
        )?;
        Ok(json!({"merged": work, "into": baseline}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::{CallOutcome, Registry};

    fn repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        init(d.path(), "main").unwrap();
        d
    }

    fn ctx(dir: &Path) -> (Db, ToolContext) {
        let db = Db::open_in_memory().unwrap();
        db.conn()
            .execute(
                // 票 03：默认 L4 会放行 git_baseline_merge 的安全网询问。本夹具守双闸，钉 L0。
                "INSERT INTO projects (id, dir, name, mode, autonomy) VALUES ('p',?1,'x','pack','L0')",
                [dir.to_string_lossy().to_string()],
            )
            .unwrap();
        db.conn()
            .execute(
                "INSERT INTO agents (id, project_id, role, status) VALUES ('a0','p','后端','active')",
                [],
            )
            .unwrap();
        (
            db,
            ToolContext {
                project_id: "p".into(),
                agent_id: "a0".into(),
                repo_root: dir.to_path_buf(),
                stage_run_id: None,
                owned_globs: vec![],
                tiers: Default::default(),
                sessions: Default::default(),
                caps: Default::default(),
                ..Default::default()
            },
        )
    }

    #[test]
    fn work_branch_commit_land() {
        let d = repo();
        ensure_work_branch(d.path(), "hexagon/work").unwrap();
        std::fs::write(d.path().join("a.txt"), "hi").unwrap();
        assert!(is_dirty(d.path()));
        assert!(commit_all(d.path(), "work: add a").unwrap());
        assert!(!is_dirty(d.path()));
        assert!(!commit_all(d.path(), "nothing").unwrap()); // 无变更=false
        land(d.path(), "hexagon/work", "main").unwrap();
        // 合入后主支包含工作分支全部提交，且当前分支切回了工作分支
        assert!(run(
            d.path(),
            &["merge-base", "--is-ancestor", "hexagon/work", "main"]
        )
        .is_ok());
        assert_eq!(
            run(d.path(), &["branch", "--show-current"]).unwrap(),
            "hexagon/work"
        );
        let log = run(d.path(), &["log", "main", "--oneline"]).unwrap();
        assert!(log.contains("work: add a"));
    }

    #[test]
    fn merge_tool_double_gated() {
        let d = repo();
        ensure_work_branch(d.path(), "hexagon/work").unwrap();
        std::fs::write(d.path().join("f.rs"), "x").unwrap();
        commit_all(d.path(), "wip").unwrap();
        let (db, c) = ctx(d.path());
        let reg = Registry::builtin();
        // 闸 1：安全网必问
        let out = reg.call(&db, &c, "git_baseline_merge", json!({})).unwrap();
        let CallOutcome::Asked(qid) = out else {
            panic!("expected ask, got {out:?}");
        };
        // 批准 → 执行合入
        let out = reg
            .resolve(&db, &c, &qid, true, None, "activation", None, "owner")
            .unwrap();
        assert!(matches!(out, CallOutcome::Done(_)));
        assert!(run(
            d.path(),
            &["merge-base", "--is-ancestor", "hexagon/work", "main"]
        )
        .is_ok());
    }

    #[test]
    fn stamp_gate_blocks_merge() {
        let d = repo();
        ensure_work_branch(d.path(), "hexagon/work").unwrap();
        let (db, c) = ctx(d.path());
        db.conn()
            .execute(
                "INSERT INTO stage_runs (id, project_id, stage_name, seq, state)
                 VALUES ('r0','p','验收',0,'waiting_stamp')",
                [],
            )
            .unwrap();
        let reg = Registry::builtin();
        let out = reg.call(&db, &c, "git_baseline_merge", json!({})).unwrap();
        let CallOutcome::Asked(qid) = out else {
            panic!("expected ask, got {out:?}");
        };
        // 批准了也执行不了——盖章闸在 exec 内
        assert!(reg
            .resolve(&db, &c, &qid, true, None, "activation", None, "owner")
            .is_err());
    }

    #[test]
    fn rewind_does_not_touch_git() {
        let d = repo();
        ensure_work_branch(d.path(), "hexagon/work").unwrap();
        std::fs::write(d.path().join("f.rs"), "x").unwrap();
        commit_all(d.path(), "wip").unwrap();
        let before = head(d.path()).unwrap();
        let (db, _c) = ctx(d.path());
        // 两个 run：seq0 done、seq1 active，回拨到 0
        db.conn()
            .execute_batch(
                "INSERT INTO stage_runs VALUES
                 ('r0','p','s0',0,'done',NULL,NULL),
                 ('r1','p','s1',1,'active',NULL,NULL);",
            )
            .unwrap();
        let pack = crate::orchestra::PackDef {
            name: "t".into(),
            version: 1,
            knobs: Default::default(),
            stages: vec![
                crate::orchestra::StageDef {
                    name: "s0".into(),
                    roles: vec![],
                    due: vec![],
                    checks: vec![],
                    quality_checks: Default::default(),
                    reviews: vec![],
                    stamp_point: false,
                    backfill_edges: vec![],
                    consult_wake: vec![],
                },
                crate::orchestra::StageDef {
                    name: "s1".into(),
                    roles: vec![],
                    due: vec![],
                    checks: vec![],
                    quality_checks: Default::default(),
                    reviews: vec![],
                    stamp_point: false,
                    backfill_edges: vec![],
                    consult_wake: vec![],
                },
            ],
        };
        crate::orchestra::rewind(&db, "p", &pack, 0).unwrap();
        assert_eq!(head(d.path()).unwrap(), before); // git 状态不变
        assert!(!is_dirty(d.path()));
    }

    #[test]
    fn physical_worktree_lifecycle_is_registered_and_removed() {
        let repo = repo();
        let target = tempfile::tempdir().unwrap();
        let path = target.path().join("session-worktree");
        let baseline = baseline_commit(repo.path(), "main").unwrap();
        assert_eq!(
            canonical_root(repo.path()).unwrap(),
            repo.path().canonicalize().unwrap()
        );
        worktree_add(repo.path(), &path, &baseline).unwrap();
        let entry = worktree_registered(repo.path(), &path).unwrap().unwrap();
        assert_eq!(entry.head, baseline);
        worktree_remove(repo.path(), &path).unwrap();
        assert!(worktree_registered(repo.path(), &path).unwrap().is_none());
        assert!(!path.exists());
    }

    #[test]
    fn physical_worktree_remove_refuses_dirty_contents() {
        let repo = repo();
        let target = tempfile::tempdir().unwrap();
        let path = target.path().join("dirty-worktree");
        let baseline = baseline_commit(repo.path(), "main").unwrap();
        worktree_add(repo.path(), &path, &baseline).unwrap();
        std::fs::write(path.join("untracked.txt"), "keep me").unwrap();
        assert!(worktree_remove(repo.path(), &path).is_err());
        assert!(path.exists());
        std::fs::remove_file(path.join("untracked.txt")).unwrap();
        worktree_remove(repo.path(), &path).unwrap();
    }

    #[test]
    fn worktree_clean_is_an_error_when_status_cannot_be_read() {
        let missing = tempfile::tempdir().unwrap();
        // Not a repository: the old `is_dirty` returned false ("clean") here.
        assert!(worktree_clean(missing.path()).is_err());
        assert!(!is_dirty(missing.path()));
    }

    #[test]
    fn physical_writes_refuse_a_proof_without_the_matching_card() {
        let repo = repo();
        let target = tempfile::tempdir().unwrap();
        let path = target.path().join("proof-tree");
        let commit = baseline_commit(repo.path(), "main").unwrap();
        let root = canonical_root(repo.path()).unwrap();
        let canonical = canonical_worktree_path(&path).unwrap();
        let generic = crate::session_host::PermissionRecheck::confirmed_for("worktree_create");
        assert!(worktree_add_verified(repo.path(), &path, &commit, "s1", &generic).is_err());
        let no_card = crate::session_host::PermissionRecheck::confirmed_for_worktree(
            "worktree_create",
            "",
            "s1",
            &root.to_string_lossy(),
            &canonical.to_string_lossy(),
            &commit,
        );
        assert!(worktree_add_verified(repo.path(), &path, &commit, "s1", &no_card).is_err());
        let other_session = crate::session_host::PermissionRecheck::confirmed_for_worktree(
            "worktree_create",
            "q1",
            "s2",
            &root.to_string_lossy(),
            &canonical.to_string_lossy(),
            &commit,
        );
        assert!(worktree_add_verified(repo.path(), &path, &commit, "s1", &other_session).is_err());
        assert!(!path.exists());
        let proof = crate::session_host::PermissionRecheck::confirmed_for_worktree(
            "worktree_create",
            "q1",
            "s1",
            &root.to_string_lossy(),
            &canonical.to_string_lossy(),
            &commit,
        );
        worktree_add_verified(repo.path(), &path, &commit, "s1", &proof).unwrap();
        // The create proof cannot delete; only its own rollback may.
        assert!(worktree_remove_verified(repo.path(), &path, &commit, "s1", &proof).is_err());
        worktree_rollback_created(repo.path(), &path, &commit, "s1", &proof).unwrap();
        assert!(!path.exists());
    }
}
