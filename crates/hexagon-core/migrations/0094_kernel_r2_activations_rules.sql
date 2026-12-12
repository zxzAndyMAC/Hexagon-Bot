-- R2-P3（rearch-r2-spec §3.3.2/§3.3.4）：read_activation facts 与 kernel
-- 原生 permission rules。additive 新表（不重建 R1 表的 spec 纪律）。

-- fs_read winner completion 写入的激活事实：写类工具的 read-first 前置
-- 判定面。过期语义继承 legacy readstate——同 path 的 write completion
-- 使旧激活失效（写自身的 completion 同时写入新 digest 的刷新激活，
-- 与 legacy exec 后 reads.record 重戳账本的语义一致）。
CREATE TABLE kernel_read_activations (
  project_id TEXT NOT NULL,
  activation_id TEXT NOT NULL,
  turn_id TEXT NOT NULL,
  path_canonical TEXT NOT NULL,
  digest TEXT,
  byte_len INTEGER NOT NULL,
  read_attempt_id TEXT NOT NULL,
  created_event_seq INTEGER NOT NULL,
  invalidated_event_seq INTEGER,
  PRIMARY KEY (project_id, activation_id)
);
CREATE INDEX idx_kernel_read_activations_path
  ON kernel_read_activations(project_id, path_canonical, invalidated_event_seq);

-- kernel 原生 permission rules（spec §3.3.4）：remember_shape 写入。
-- 共存期 legacy turn 用 legacy rules、kernel turn 用本表+epoch import
-- 快照——分叉是有意语义不回写。shape 匹配是 decider 纯函数。
CREATE TABLE kernel_permission_rules (
  project_id TEXT NOT NULL,
  rule_id TEXT NOT NULL,
  tool TEXT NOT NULL,
  shape TEXT NOT NULL,
  effect TEXT NOT NULL CHECK (effect IN ('allow','deny')),
  scope TEXT NOT NULL CHECK (scope IN ('project','activation')),
  agent_id TEXT,
  turn_id TEXT,
  provenance TEXT NOT NULL,
  created_event_seq INTEGER NOT NULL,
  created_wall_ms INTEGER NOT NULL,
  PRIMARY KEY (project_id, rule_id)
);

-- writeguard capture 在批决策期落 durable（effect 创建两条路径——批决策
-- head 与 promotion——都必须能取到同一 capture；promotion 时点原 model
-- completion observation 已不在手，唯一权威存处是 batch item 行）。
ALTER TABLE kernel_tool_batch_items ADD COLUMN writeguard_capture TEXT;
