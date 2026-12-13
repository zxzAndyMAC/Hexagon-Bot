//! SQLite 访问层：连接 + 有序可重放迁移。
//!
//! 迁移即真相：`migrations/NNNN_name.sql` 按文件名序应用，已应用的版本记进
//! `schema_migrations`；从空库可一路重放到最新。

use rusqlite::Connection;
use std::path::Path;

/// QA14 / 2026-10-05: raw open/read/close of a live SQLite inode clears
/// this process's POSIX locks, including the WAL SHM dead-man-switch lock.
/// The isolated reproducer then observed a legitimate client truncate SHM to
/// 3 bytes and SIGBUS the live mapping. Binary detection after reading and
/// gitignore exclusions were rejected: neither protects explicit reads/aliases.
/// Refusing an ambiguous hard link costs an external edit; allowing it can
/// lose database locks or overwrite state. Prefer refusal before any file open.
pub(crate) fn validate_generic_file_access(path: &Path) -> std::io::Result<()> {
    let started = std::time::Instant::now();
    if generic_file_access_allowed(path) {
        return Ok(());
    }
    crate::diag::note(
        crate::diag::CLASS_REJECT,
        true,
        None,
        None,
        None,
        None,
        "generic_file_access",
        "workbench_state_or_ambiguous_identity",
        started,
    );
    Err(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        "workbench database files and ambiguous hard links require dedicated APIs",
    ))
}

fn generic_file_access_allowed(path: &Path) -> bool {
    // R2-P3：控制流单实现收口 tools::path_io 纯核（LiveIo 直驱，行为不变）。
    crate::tools::path_io::core_generic_file_access_allowed(&crate::tools::path_io::LiveIo, path)
}

/// 迁移清单：(版本名, SQL)。追加新迁移 = 往数组尾部加一行，禁止改已发布的项。
const MIGRATIONS: &[(&str, &str)] = &[
    ("0001_init", include_str!("../migrations/0001_init.sql")),
    (
        "0002_rule_stage",
        include_str!("../migrations/0002_rule_stage.sql"),
    ),
    (
        "0003_artifact_content",
        include_str!("../migrations/0003_artifact_content.sql"),
    ),
    (
        "0004_usage_stage",
        include_str!("../migrations/0004_usage_stage.sql"),
    ),
    (
        "0005_agent_globs",
        include_str!("../migrations/0005_agent_globs.sql"),
    ),
    (
        "0006_interrupted",
        include_str!("../migrations/0006_interrupted.sql"),
    ),
    (
        "0007_install",
        include_str!("../migrations/0007_install.sql"),
    ),
    (
        "0008_role_defs",
        include_str!("../migrations/0008_role_defs.sql"),
    ),
    (
        "0009_reviewer_mode",
        include_str!("../migrations/0009_reviewer_mode.sql"),
    ),
    (
        "0010_agent_cursors",
        include_str!("../migrations/0010_agent_cursors.sql"),
    ),
    (
        "0011_question_idem",
        include_str!("../migrations/0011_question_idem.sql"),
    ),
    (
        "0012_event_schema",
        include_str!("../migrations/0012_event_schema.sql"),
    ),
    (
        "0013_message_attachments",
        include_str!("../migrations/0013_message_attachments.sql"),
    ),
    (
        "0014_message_thinking",
        include_str!("../migrations/0014_message_thinking.sql"),
    ),
    (
        "0015_autonomy_l4",
        include_str!("../migrations/0015_autonomy_l4.sql"),
    ),
    (
        "0016_decision_slot",
        include_str!("../migrations/0016_decision_slot.sql"),
    ),
    (
        "0017_grant_card",
        include_str!("../migrations/0017_grant_card.sql"),
    ),
    (
        "0018_opening_intake",
        include_str!("../migrations/0018_opening_intake.sql"),
    ),
    (
        "0019_role_def_surface",
        include_str!("../migrations/0019_role_def_surface.sql"),
    ),
    (
        "0020_agent_peers",
        include_str!("../migrations/0020_agent_peers.sql"),
    ),
    (
        "0021_code_index",
        include_str!("../migrations/0021_code_index.sql"),
    ),
    (
        "0022_stall_card",
        include_str!("../migrations/0022_stall_card.sql"),
    ),
    (
        "0023_sensitive_index_reset",
        include_str!("../migrations/0023_sensitive_index_reset.sql"),
    ),
    (
        "0024_tool_actions",
        include_str!("../migrations/0024_tool_actions.sql"),
    ),
    (
        "0025_action_recovery",
        include_str!("../migrations/0025_action_recovery.sql"),
    ),
    (
        "0026_request_usage",
        include_str!("../migrations/0026_request_usage.sql"),
    ),
    (
        "0027_request_reservations",
        include_str!("../migrations/0027_request_reservations.sql"),
    ),
    (
        "0028_write_preconditions",
        include_str!("../migrations/0028_write_preconditions.sql"),
    ),
    (
        "0029_artifact_materializations",
        include_str!("../migrations/0029_artifact_materializations.sql"),
    ),
    (
        "0030_policy_changes",
        include_str!("../migrations/0030_policy_changes.sql"),
    ),
    (
        "0031_evaluation_runs",
        include_str!("../migrations/0031_evaluation_runs.sql"),
    ),
    (
        "0032_evaluation_batches",
        include_str!("../migrations/0032_evaluation_batches.sql"),
    ),
    (
        "0033_evaluation_plans",
        include_str!("../migrations/0033_evaluation_plans.sql"),
    ),
    (
        "0034_evaluation_isolation",
        include_str!("../migrations/0034_evaluation_isolation.sql"),
    ),
    (
        "0035_evaluation_human",
        include_str!("../migrations/0035_evaluation_human.sql"),
    ),
    (
        "0036_evaluation_outcomes",
        include_str!("../migrations/0036_evaluation_outcomes.sql"),
    ),
    (
        "0037_evaluation_budget",
        include_str!("../migrations/0037_evaluation_budget.sql"),
    ),
    (
        "0038_evaluation_controls",
        include_str!("../migrations/0038_evaluation_controls.sql"),
    ),
    (
        "0039_evaluation_recovery",
        include_str!("../migrations/0039_evaluation_recovery.sql"),
    ),
    (
        "0040_evaluation_supplements",
        include_str!("../migrations/0040_evaluation_supplements.sql"),
    ),
    (
        "0041_evaluation_candidates",
        include_str!("../migrations/0041_evaluation_candidates.sql"),
    ),
    (
        "0042_candidate_quality_view",
        include_str!("../migrations/0042_candidate_quality_view.sql"),
    ),
    (
        "0043_experience_proposals",
        include_str!("../migrations/0043_experience_proposals.sql"),
    ),
    (
        "0044_experience_entries",
        include_str!("../migrations/0044_experience_entries.sql"),
    ),
    (
        "0045_experience_limits",
        include_str!("../migrations/0045_experience_limits.sql"),
    ),
    (
        "0046_experience_controls",
        include_str!("../migrations/0046_experience_controls.sql"),
    ),
    (
        "0047_experience_role_skills",
        include_str!("../migrations/0047_experience_role_skills.sql"),
    ),
    (
        "0048_evaluation_billing",
        include_str!("../migrations/0048_evaluation_billing.sql"),
    ),
    (
        "0049_approval_mode",
        include_str!("../migrations/0049_approval_mode.sql"),
    ),
    (
        "0050_permission_rule_agent",
        include_str!("../migrations/0050_permission_rule_agent.sql"),
    ),
    (
        "0051_design_directions",
        include_str!("../migrations/0051_design_directions.sql"),
    ),
    (
        "0052_quality_baselines",
        include_str!("../migrations/0052_quality_baselines.sql"),
    ),
    (
        "0053_permission_execution_scope",
        include_str!("../migrations/0053_permission_execution_scope.sql"),
    ),
    (
        "0054_browser_element_refs",
        include_str!("../migrations/0054_browser_element_refs.sql"),
    ),
    (
        "0055_timeline_receipt_indexes",
        include_str!("../migrations/0055_timeline_receipt_indexes.sql"),
    ),
    (
        "0056_project_permissions",
        include_str!("../migrations/0056_project_permissions.sql"),
    ),
    (
        "0057_project_delegation",
        include_str!("../migrations/0057_project_delegation.sql"),
    ),
    (
        "0058_session_host",
        include_str!("../migrations/0058_session_host.sql"),
    ),
    (
        "0059_session_triggers",
        include_str!("../migrations/0059_session_triggers.sql"),
    ),
    (
        "0060_worktree_card",
        include_str!("../migrations/0060_worktree_card.sql"),
    ),
    (
        "0061_message_model",
        include_str!("../migrations/0061_message_model.sql"),
    ),
    (
        "0062_intake_draft_discarded",
        include_str!("../migrations/0062_intake_draft_discarded.sql"),
    ),
    (
        "0063_agent_removed",
        include_str!("../migrations/0063_agent_removed.sql"),
    ),
    (
        "0064_push_rename",
        include_str!("../migrations/0064_push_rename.sql"),
    ),
    (
        "0065_release_targets",
        include_str!("../migrations/0065_release_targets.sql"),
    ),
    (
        "0066_release_card",
        include_str!("../migrations/0066_release_card.sql"),
    ),
    (
        "0067_release_target_card",
        include_str!("../migrations/0067_release_target_card.sql"),
    ),
    (
        "0068_execution_index",
        include_str!("../migrations/0068_execution_index.sql"),
    ),
    (
        "0069_execution_evidence",
        include_str!("../migrations/0069_execution_evidence.sql"),
    ),
    (
        "0070_request_attempts",
        include_str!("../migrations/0070_request_attempts.sql"),
    ),
    (
        "0071_child_dispatch",
        include_str!("../migrations/0071_child_dispatch.sql"),
    ),
    (
        "0072_request_timing",
        include_str!("../migrations/0072_request_timing.sql"),
    ),
    (
        "0073_mcp_generation",
        include_str!("../migrations/0073_mcp_generation.sql"),
    ),
    (
        "0074_search_citations",
        include_str!("../migrations/0074_search_citations.sql"),
    ),
    (
        "0075_experience_load_receipts",
        include_str!("../migrations/0075_experience_load_receipts.sql"),
    ),
    (
        "0076_task_board_receipt_source",
        include_str!("../migrations/0076_task_board_receipt_source.sql"),
    ),
    (
        "0077_hook_skill_receipts",
        include_str!("../migrations/0077_hook_skill_receipts.sql"),
    ),
    (
        "0078_hook_skill_delivery_attempts",
        include_str!("../migrations/0078_hook_skill_delivery_attempts.sql"),
    ),
    (
        "0079_hook_skill_freeze_state",
        include_str!("../migrations/0079_hook_skill_freeze_state.sql"),
    ),
    (
        "0090_kernel_shadow_core",
        include_str!("../migrations/0090_kernel_shadow_core.sql"),
    ),
    (
        "0091_kernel_r2_groundwork",
        include_str!("../migrations/0091_kernel_r2_groundwork.sql"),
    ),
    (
        "0092_kernel_r2_stream_retry",
        include_str!("../migrations/0092_kernel_r2_stream_retry.sql"),
    ),
    (
        "0093_kernel_r2_permission_class",
        include_str!("../migrations/0093_kernel_r2_permission_class.sql"),
    ),
    (
        "0094_kernel_r2_activations_rules",
        include_str!("../migrations/0094_kernel_r2_activations_rules.sql"),
    ),
    (
        "0095_kernel_r2_cancel",
        include_str!("../migrations/0095_kernel_r2_cancel.sql"),
    ),
    (
        "0096_kernel_r2_epoch_import",
        include_str!("../migrations/0096_kernel_r2_epoch_import.sql"),
    ),
    (
        "0097_kernel_r2_exporter",
        include_str!("../migrations/0097_kernel_r2_exporter.sql"),
    ),
];

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

pub struct Db {
    conn: Connection,
    pub(crate) incarnation: std::sync::Arc<()>,
    pub(crate) action_clock: std::sync::Arc<crate::action_timing::Clock>,
}

impl Db {
    /// 打开（必要时创建）项目数据库并迁移到最新。
    pub fn open(path: impl AsRef<Path>) -> Result<Self, DbError> {
        Self::init(Connection::open(path)?)
    }

    /// D09: control polling connects only to an initialized current database.
    /// Never create/migrate in a stream callback: migration scans add latency
    /// and can block cancellation behind unrelated schema writes.
    pub(crate) fn open_current(path: impl AsRef<Path>) -> Result<Self, DbError> {
        let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        conn.busy_timeout(std::time::Duration::from_millis(250))?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let current: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version=?1)",
            [MIGRATIONS.last().expect("schema migrations exist").0],
            |r| r.get(0),
        )?;
        if !current {
            return Err(DbError::Sqlite(rusqlite::Error::InvalidQuery));
        }
        Ok(Self {
            conn,
            incarnation: Default::default(),
            action_clock: Default::default(),
        })
    }

    /// 测试用：在 `path` 建一份只迁移到 `last`（含）的旧版本库，供「旧库升级读回」
    /// 测试写旧形状的行，再用 [`Db::open`] 跑剩余迁移。
    #[cfg(test)]
    pub(crate) fn create_migrated_until(path: &Path, last: &str) -> Connection {
        assert!(
            MIGRATIONS.iter().any(|(v, _)| *v == last),
            "unknown migration {last}"
        );
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(
            "CREATE TABLE schema_migrations (
                version TEXT PRIMARY KEY,
                applied_at TEXT NOT NULL DEFAULT (datetime('now'))
            );",
        )
        .unwrap();
        for (version, sql) in MIGRATIONS {
            conn.execute_batch(sql).unwrap();
            conn.execute(
                "INSERT INTO schema_migrations (version) VALUES (?1)",
                [version],
            )
            .unwrap();
            if *version == last {
                break;
            }
        }
        conn
    }

    /// I07: the control connection must belong to this particular opening.
    /// A path or p1 also matches a later reopening and independent memory DBs.
    pub fn open_control_peer(&self) -> Result<Self, DbError> {
        let path = self.path().ok_or(rusqlite::Error::InvalidQuery)?;
        let mut peer = Self::open(path)?;
        peer.incarnation = self.incarnation.clone();
        peer.action_clock = self.action_clock.clone();
        Ok(peer)
    }

    /// 内存库，测试用。
    pub fn open_in_memory() -> Result<Self, DbError> {
        Self::init(Connection::open_in_memory()?)
    }

    /// kernel tool worker 执行 shim 的锚点（t2 衰变调查根因修复）：
    /// shared-cache in-memory，每 runtime 迁移一次。钉死为什么不是
    /// 逐次执行开库——open_in_memory 的全量迁移套件（~174 条 DDL）
    /// solo ~75ms、全量套并行负载下放大到秒级（纯 CPU parse×分配器
    /// 竞争），曾是 t2 家族 decaying timing margin 的机制级根因。
    /// 被否决方案：(a) 逐次开库免税=免迁移 shim——bash 经 sessions
    /// 读 agent_role 等空表，缺表报错非空结果，工具直接失败；
    /// (b) Mutex 共享单连接——锁跨 exec 持有会把并行工具串行化
    /// （并行 bash 长任务阻塞 fs_write），制造新的衰变源。
    pub(crate) fn open_shim_anchor(uri: &str) -> Result<Self, DbError> {
        Self::init(Connection::open(uri)?)
    }

    /// worker 侧连接：零迁移（schema 由锚点保证——锚点生命周期覆盖
    /// worker 首次打开：dispatcher spawn 即执行，且 worker 自连后
    /// shared-cache 库由任一存活连接续命）。打开成本为微秒级。
    pub(crate) fn open_shim_worker(uri: &str) -> Result<Self, DbError> {
        let conn = Connection::open(uri)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        Ok(Self {
            conn,
            incarnation: Default::default(),
            action_clock: Default::default(),
        })
    }

    fn init(conn: Connection) -> Result<Self, DbError> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        // 票 04/05：壳层在回合进行中用第二条连接写 owner 消息/暂停事件，
        // WAL 单写者瞬间撞车 → busy_timeout 兜底，不然偶发 SQLITE_BUSY。
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let db = Self {
            conn,
            incarnation: Default::default(),
            action_clock: Default::default(),
        };
        db.migrate()?;
        Ok(db)
    }

    fn migrate(&self) -> Result<(), DbError> {
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                version TEXT PRIMARY KEY,
                applied_at TEXT NOT NULL DEFAULT (datetime('now'))
            );",
        )?;
        // 表重建类迁移（如 0006）要求迁移期外键关闭——PRAGMA 在事务外才生效。
        self.conn.pragma_update(None, "foreign_keys", "OFF")?;
        for (version, sql) in MIGRATIONS {
            let applied: bool = self.conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = ?1)",
                [version],
                |r| r.get(0),
            )?;
            if applied {
                continue;
            }
            log::info!("applying migration {version}");
            let tx = self.conn.unchecked_transaction()?;
            tx.execute_batch(sql)?;
            tx.execute(
                "INSERT INTO schema_migrations (version) VALUES (?1)",
                [version],
            )?;
            tx.commit()?;
        }
        self.conn.pragma_update(None, "foreign_keys", "ON")?;
        Ok(())
    }

    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    /// 库文件路径（子代理线程用——rusqlite Connection 不跨线程，
    /// 派遣线程自己开第二连接）。内存库/临时库的路径是空串——
    /// `Db::open("")` 会开一份全新临时库（agents 表空空如也，
    /// 嵌套回合上来就 NoAgent），必须滤掉让调用方退化内联路径。
    pub fn path(&self) -> Option<std::path::PathBuf> {
        self.conn
            .path()
            .filter(|p| !p.is_empty())
            .map(std::path::PathBuf::from)
    }

    /// 项目内短 id：`{prefix}{n}`，n 按 prefix 单调递增（存 id_counters）。
    pub fn next_id(&self, prefix: &str) -> Result<i64, DbError> {
        self.conn.execute(
            "CREATE TABLE IF NOT EXISTS id_counters (prefix TEXT PRIMARY KEY, n INTEGER NOT NULL)",
            [],
        )?;
        self.conn.execute(
            "INSERT INTO id_counters (prefix, n) VALUES (?1, 1)
             ON CONFLICT(prefix) DO UPDATE SET n = n + 1",
            [prefix],
        )?;
        let n: i64 = self.conn.query_row(
            "SELECT n FROM id_counters WHERE prefix = ?1",
            [prefix],
            |r| r.get(0),
        )?;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table_names(db: &Db) -> Vec<String> {
        let mut st = db
            .conn()
            .prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")
            .unwrap();
        st.query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    #[test]
    fn migrates_from_empty_and_is_idempotent() {
        let db = Db::open_in_memory().unwrap();
        // 重放：再迁移一次不应报错也不重复应用
        db.migrate().unwrap();
        let n: i64 = db
            .conn()
            .query_row("SELECT COUNT(*) FROM schema_migrations", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n as usize, MIGRATIONS.len());
    }

    /// R2-SPEC §7 验收：0091 纯 additive——mode_r2 列存在且词表扩展含
    /// internal_kernel；R1 词表行（mode_r2 NULL）语义不变；重复 open
    /// idempotent；0090 全部表原样在。
    #[test]
    fn kernel_0091_additive_mode_vocabulary() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        for round in 0..2 {
            let db = Db::open(&path).unwrap();
            let n = |sql: &str| {
                db.conn()
                    .query_row(sql, [], |r| r.get::<_, i64>(0))
                    .unwrap()
            };
            assert_eq!(
                n("SELECT COUNT(*) FROM schema_migrations WHERE version='0091_kernel_r2_groundwork'"),
                1,
                "round {round}"
            );
            assert_eq!(
                n("SELECT COUNT(*) FROM pragma_table_info('kernel_runtime_modes') WHERE name='mode_r2'"),
                1,
                "mode_r2 column must exist"
            );
            db.conn()
                .execute_batch("INSERT OR IGNORE INTO projects(id,dir,name,mode) VALUES('p91','fixture','fixture','pack');")
                .unwrap();
            // R1 词表值仍可写（mode_r2 NULL 兼容路径）。
            db.conn()
                .execute_batch("INSERT OR REPLACE INTO kernel_runtime_modes(project_id,mode,updated_by,updated_wall_ms) VALUES('p91','off','test',0);")
                .unwrap();
            // R2 扩展词表可写进 mode_r2。
            db.conn()
                .execute_batch("UPDATE kernel_runtime_modes SET mode_r2='internal_kernel' WHERE project_id='p91';")
                .unwrap();
            let effective: String = db
                .conn()
                .query_row(
                    "SELECT COALESCE(mode_r2, mode) FROM kernel_runtime_modes WHERE project_id='p91'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(effective, "internal_kernel");
            // 非法词表值被 CHECK 拒绝。
            let bad = db.conn().execute_batch(
                "UPDATE kernel_runtime_modes SET mode_r2='bogus' WHERE project_id='p91';",
            );
            assert!(bad.is_err(), "unknown mode must fail CHECK");
            drop(db);
        }
    }

    /// R1-SPEC §4.1 验收：0090 纯 additive、重复 open idempotent、row absent=off、
    /// 关键约束存在、append-only trigger 四面墙拒写。
    #[test]
    fn kernel_0090_additive_idempotent_and_append_only() {
        let kernel_tables = [
            "kernel_commands",
            "kernel_events",
            "kernel_turns",
            "kernel_turn_messages",
            "kernel_effects",
            "kernel_effect_attempts",
            "kernel_tool_batch_items",
            "kernel_permissions",
            "kernel_usage_entries",
            "kernel_stream_checkpoints",
            "kernel_recovery_items",
            "kernel_runtime_modes",
        ];
        for last in [None, Some("0079_hook_skill_freeze_state")] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("state.db");
            if let Some(version) = last {
                let old = Db::create_migrated_until(&path, version);
                old.execute_batch("INSERT INTO projects(id,dir,name,mode) VALUES('p','fixture','fixture','pack');").unwrap();
                drop(old);
            }
            // 重复 open 两次：幂等。
            for round in 0..2 {
                let db = Db::open(&path).unwrap();
                let n = |sql: &str, params: &[&dyn rusqlite::ToSql]| {
                    db.conn()
                        .query_row(sql, params, |r| r.get::<_, i64>(0))
                        .unwrap()
                };
                assert_eq!(
                    n(
                        "SELECT COUNT(*) FROM schema_migrations WHERE version='0090_kernel_shadow_core'",
                        &[]
                    ),
                    1,
                    "round {round}"
                );
                for t in kernel_tables {
                    assert_eq!(
                        n(
                            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                            &[&t]
                        ),
                        1,
                        "table {t} missing"
                    );
                }
                // row absent = off（INV-A11）：迁移后 runtime_modes 不得有自动行。
                assert_eq!(n("SELECT COUNT(*) FROM kernel_runtime_modes", &[]), 0);
                // legacy 表未被改动：projects 行原样保留。
                assert_eq!(
                    n("SELECT COUNT(*) FROM projects", &[]),
                    i64::from(last.is_some())
                );
                drop(db);
            }
            // append-only trigger 四面墙：UPDATE/DELETE 必须失败。
            let db = Db::open(&path).unwrap();
            if last.is_none() {
                db.conn().execute_batch("INSERT INTO projects(id,dir,name,mode) VALUES('p','fixture','fixture','pack');").unwrap();
            }
            db.conn().execute_batch(
                "INSERT INTO kernel_commands(project_id,command_id,kind,schema_version,idempotency_key,actor_kind,actor_id,process_incarnation,payload_json,payload_sha256,received_wall_ms,receipt_status)
                 VALUES('p','cmd_test','ConfigureKernel',1,'k','harness','h','i0','{}','00',0,'accepted');
                 INSERT INTO kernel_events(project_id,event_id,kind,schema_version,command_id,payload_json,payload_sha256,wall_ms)
                 VALUES('p','kev_test','kernel_configured',1,'cmd_test','{}','00',0);"
            )
            .unwrap();
            for (table, sql_upd, sql_del) in [
                (
                    "kernel_commands",
                    "UPDATE kernel_commands SET kind='x' WHERE command_id='cmd_test'",
                    "DELETE FROM kernel_commands WHERE command_id='cmd_test'",
                ),
                (
                    "kernel_events",
                    "UPDATE kernel_events SET kind='x' WHERE event_id='kev_test'",
                    "DELETE FROM kernel_events WHERE event_id='kev_test'",
                ),
            ] {
                assert!(
                    db.conn().execute_batch(sql_upd).is_err(),
                    "{table} UPDATE must be rejected by trigger"
                );
                assert!(
                    db.conn().execute_batch(sql_del).is_err(),
                    "{table} DELETE must be rejected by trigger"
                );
            }
            // turn_messages / stream_checkpoints 两面墙需要父行：先造 turn。
            db.conn().execute_batch(
                "INSERT INTO kernel_turns(project_id,turn_id,agent_id,activation_root_turn_id,state,instruction,instruction_sha256,model_slot,resolution_json,resolution_sha256,initial_tools_json,initial_tools_sha256,continuation_index,round,next_message_seq,created_event_seq,updated_event_seq,created_wall_ms,updated_wall_ms)
                 VALUES('p','ktr_t','a0','ktr_t','model_effect_active','i','00','default','{}','00','[]','00',0,0,0,1,1,0,0);
                 INSERT INTO kernel_turn_messages(project_id,turn_id,seq,role,content_json,content_sha256,origin_event_seq,wall_ms)
                 VALUES('p','ktr_t',0,'system','[]','00',1,0);
                 INSERT INTO kernel_stream_checkpoints(project_id,turn_id,effect_id,attempt_id,checkpoint_seq,kind,content_json,content_sha256,byte_len,origin_event_seq,wall_ms)
                 VALUES('p','ktr_t','ke_t','ka_t',0,'terminal','{}','00',0,1,0);"
            )
            .unwrap();
            for (table, sql_upd, sql_del) in [
                (
                    "kernel_turn_messages",
                    "UPDATE kernel_turn_messages SET role='x' WHERE turn_id='ktr_t'",
                    "DELETE FROM kernel_turn_messages WHERE turn_id='ktr_t'",
                ),
                (
                    "kernel_stream_checkpoints",
                    "UPDATE kernel_stream_checkpoints SET kind='x' WHERE turn_id='ktr_t'",
                    "DELETE FROM kernel_stream_checkpoints WHERE turn_id='ktr_t'",
                ),
            ] {
                assert!(
                    db.conn().execute_batch(sql_upd).is_err(),
                    "{table} UPDATE must be rejected by trigger"
                );
                assert!(
                    db.conn().execute_batch(sql_del).is_err(),
                    "{table} DELETE must be rejected by trigger"
                );
            }
            // 关键约束：effects idempotency unique、attempts (effect,no) unique、
            // permissions (turn,batch,ordinal) unique、recovery (project,effect) unique、
            // usage (effect,attempt) unique。
            let uniq = |index_table: &str, cols: &str| {
                let cnt: i64 = db
                    .conn()
                    .query_row(
                        "SELECT COUNT(*) FROM pragma_index_list(?1) WHERE origin='u'",
                        [index_table],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert!(cnt >= 1, "{index_table} missing unique index over {cols}");
            };
            uniq("kernel_effects", "project_id,idempotency_key");
            uniq("kernel_effect_attempts", "project_id,effect_id,attempt_no");
            uniq("kernel_permissions", "project_id,turn_id,batch_id,ordinal");
            uniq("kernel_recovery_items", "project_id,effect_id");
            uniq("kernel_usage_entries", "project_id,effect_id,attempt_id");
            uniq(
                "kernel_tool_batch_items",
                "project_id,batch_id,tool_call_id",
            );
            drop(db);
        }
    }

    #[test]
    fn outbound_0078_upgrades_empty_w16_and_0077_without_historical_attempts() {
        for last in [
            None,
            Some("0074_search_citations"),
            Some("0077_hook_skill_receipts"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("state.db");
            if let Some(version) = last {
                let old = Db::create_migrated_until(&path, version);
                old.pragma_update(None, "foreign_keys", "ON").unwrap();
                old.execute_batch("INSERT INTO projects(id,dir,name,mode) VALUES('p','fixture','fixture','pack');
                    INSERT INTO events(id,project_id,kind,payload) VALUES(4,'p','system','{}');
                    INSERT INTO usage(id,project_id,record_kind,request_id,request_state) VALUES(5,'p','request','historical','succeeded');").unwrap();
                if version == "0077_hook_skill_receipts" {
                    old.execute_batch("INSERT INTO hook_skill_events(event_key,envelope,matches_json) VALUES('e','{}','[]');
                        INSERT INTO hook_skill_receipts(execution_key,event_key,snapshot) VALUES('x','e','{}');
                        INSERT INTO hook_skill_deliveries(execution_key,request_id) VALUES('x',4);").unwrap();
                }
                drop(old);
                assert!(Db::open_current(&path).is_err());
            }
            for _ in 0..2 {
                let db = Db::open(&path).unwrap();
                let n = |sql: &str| {
                    db.conn()
                        .query_row(sql, [], |r| r.get::<_, i64>(0))
                        .unwrap()
                };
                assert_eq!(n("SELECT COUNT(*) FROM schema_migrations WHERE version='0078_hook_skill_delivery_attempts'"),1);
                assert_eq!(n("SELECT COUNT(*) FROM hook_skill_delivery_attempts"), 0);
                assert_eq!(n("SELECT COUNT(*) FROM usage WHERE id=5 AND request_id='historical' AND request_state='succeeded'"),i64::from(last.is_some()));
                assert_eq!(n("SELECT COUNT(*) FROM hook_skill_deliveries WHERE execution_key='x' AND request_id=4"),i64::from(last==Some("0077_hook_skill_receipts")));
                assert_eq!(n("SELECT COUNT(*) FROM pragma_foreign_key_list('hook_skill_delivery_attempts')"),3);
                assert_eq!(n("SELECT COUNT(*) FROM pragma_foreign_key_check"), 0);
                assert_eq!(n("SELECT COUNT(*) FROM pragma_table_info('hook_skill_delivery_attempts') WHERE (name='execution_key' AND pk=1) OR (name='usage_row_id' AND pk=2)"),2);
                assert!(db
                    .conn()
                    .execute(
                        "INSERT INTO hook_skill_delivery_attempts VALUES('missing',4,5,?1)",
                        ["0".repeat(64)]
                    )
                    .is_err());
                drop(db);
                Db::open_current(&path).unwrap();
            }
        }
    }

    /// ADR 0093 / 0064: a pre-rename database reads back as push — cards keep
    /// their state and payload, every publish_* event survives under its new
    /// name, the old card wording follows, and no publish row is left behind.
    #[test]
    fn adr0093_publish_rows_migrate_to_push() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = Db::create_migrated_until(&path, "0063_agent_removed");
        old.execute_batch(
            r#"INSERT INTO projects (id, dir, name, mode) VALUES ('p', '/tmp/x', 'x', 'pack');
            INSERT INTO pending_questions (id, project_id, kind, payload, state) VALUES
              ('q1', 'p', 'publish', '{"remote":"origin","baseline":"main","warning":"远程发布不可逆：代码与产物将推送到项目外部"}', 'queued'),
              ('q2', 'p', 'publish', '{"remote":"origin"}', 'answered'),
              ('q3', 'p', 'permission', '{"tool":"bash"}', 'queued');
            INSERT INTO events (project_id, kind, payload) VALUES
              ('p', 'publish_requested', '{"remote":"origin","question_id":"q1"}'),
              ('p', 'publish_confirmed', '{"remote":"origin","question_id":"q2"}'),
              ('p', 'publish_rejected', '{"question_id":"q2"}'),
              ('p', 'publish_failed', '{"remote":"origin","error":"x"}'),
              ('p', 'system', '{"kind":"managed_decision","card_id":"q2","card_kind":"publish","action":"publish","outcome":"published"}');"#,
        )
        .unwrap();
        drop(old);

        let db = Db::open(&path).unwrap();
        let q1 = crate::cards::get_queued(&db, "q1", crate::cards::CardKind::Push).unwrap();
        assert_eq!(q1.payload["remote"], "origin");
        assert_eq!(
            q1.payload["warning"],
            "推送不可逆：代码与产物将推送到项目外部"
        );
        let q2 = crate::cards::get(&db, "q2").unwrap();
        assert_eq!(
            (q2.kind.as_str(), q2.state),
            ("push", crate::cards::CardState::Answered)
        );
        assert_eq!(crate::cards::get(&db, "q3").unwrap().kind, "permission");
        use crate::trace::EventKind as K;
        for kind in [
            K::PushRequested,
            K::PushConfirmed,
            K::PushRejected,
            K::PushFailed,
        ] {
            assert_eq!(db.events("p", Some(&[kind])).unwrap().len(), 1, "{kind:?}");
        }
        let leftover: i64 = db
            .conn()
            .query_row(
                "SELECT (SELECT COUNT(*) FROM events WHERE kind LIKE 'publish%' OR payload LIKE '%\"publish%')
                      + (SELECT COUNT(*) FROM pending_questions WHERE kind = 'publish')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(leftover, 0);
        // The rebuilt CHECK refuses the old kind.
        assert!(db
            .conn()
            .execute(
                "INSERT INTO pending_questions (id, project_id, kind) VALUES ('q9', 'p', 'publish')",
                [],
            )
            .is_err());
    }

    #[test]
    fn covers_every_spec_entity() {
        let db = Db::open_in_memory().unwrap();
        let tables = table_names(&db);
        // spec「逻辑表」逐实体核对（team 由 agents 集合表达）
        for t in [
            "projects",
            "agents",
            "grants",
            "stage_runs",
            "artifacts",
            "events",
            "messages",
            "permission_rules",
            "usage",
            "proposals",
            "pending_questions",
        ] {
            assert!(tables.contains(&t.to_string()), "missing table {t}");
        }
    }

    #[test]
    fn foreign_keys_enforced() {
        let db = Db::open_in_memory().unwrap();
        let r = db.conn().execute(
            "INSERT INTO agents (id, project_id, role) VALUES ('a1','no-such','后端')",
            [],
        );
        assert!(r.is_err());
    }
}

#[cfg(test)]
mod generic_file_access_properties {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn qa14_database_family_is_never_generic_file_content(suffix in "[-a-z0-9]{0,18}", upper in any::<bool>(), normalized in any::<bool>()) {
            let root = tempfile::tempdir().unwrap();
            let family = format!("state.db{suffix}");
            let family = if upper { family.to_ascii_uppercase() } else { family };
            let dir = if upper { ".HEXAGON" } else { ".hexagon" };
            let path = if normalized { root.path().join(format!("./docs/../{dir}/{family}")) } else { root.path().join(dir).join(family) };
            prop_assert!(!generic_file_access_allowed(&path));
        }

        #[test]
        fn qa14_normal_source_and_deliverables_remain_readable(name in "[a-z]{1,20}") {
            let root = tempfile::tempdir().unwrap();
            for rel in [format!("src/{name}.rs"),format!(".hexagon/docs/{name}.md"),"src/state.db".into()] {
                let path=root.path().join(rel);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path,"ordinary content").unwrap();
                prop_assert!(generic_file_access_allowed(&path));
            }
        }
    }

    #[cfg(unix)]
    proptest! {
        #[test]
        fn qa14_state_symlink_and_hardlink_aliases_are_refused(alias in "[a-z]{1,20}", hard in any::<bool>()) {
            let root=tempfile::tempdir().unwrap();
            let state=root.path().join(".hexagon/state.db-shm");
            std::fs::create_dir_all(state.parent().unwrap()).unwrap();
            std::fs::write(&state,"fixture").unwrap();
            let path=root.path().join(alias);
            if hard {std::fs::hard_link(&state,&path).unwrap();} else {std::os::unix::fs::symlink(&state,&path).unwrap();}
            prop_assert!(!generic_file_access_allowed(&path));
        }
    }
}
