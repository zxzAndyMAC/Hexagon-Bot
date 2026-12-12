-- R2-P5c exporter（spec §4.3）：kernel facts→legacy 读模型的唯一双写
-- 方向。两件 additive：
--
-- 1) legacy 展示表来源标记列（source TEXT，NULL=legacy 行/'kernel'=
-- exporter 翻译行）。裁决记录：否决 id 前缀（AUTOINCREMENT 整数 id
-- 无前缀空间）与 payload 内嵌（污染语义+过滤需 json_extract 全扫）。
-- nullable 加列不改 legacy schema 语义=spec 原则内。legacy operational
-- 路径（resume/recovery/actions 状态机）不得操作 source='kernel' 行
-- ——防混线扫描闸随本包落地 check-arch 检查。
ALTER TABLE messages ADD COLUMN source TEXT;
ALTER TABLE events ADD COLUMN source TEXT;
ALTER TABLE usage ADD COLUMN source TEXT;

-- 2) kernel export outbox：writer commit 同事务写入（spec §4.3 同事务
-- 原子——崩溃只可能丢 postcommit 翻译不丢 kernel 事实，恢复时从未
-- 标记行重放补齐）。drain 后 translated_wall_ms 盖章；NULL=待翻译。
CREATE TABLE kernel_export_outbox (
  project_id TEXT NOT NULL,
  event_seq INTEGER NOT NULL,
  kind TEXT NOT NULL,
  translated_wall_ms INTEGER,
  PRIMARY KEY (project_id, event_seq)
);
CREATE INDEX idx_kernel_export_outbox_pending
  ON kernel_export_outbox(project_id, translated_wall_ms);
