-- R2-P3（rearch-r2-spec §3.3 T1）：permission class 决策期落 durable。
-- 证据时代的 permission class 不可在 promotion 路径重算（fs 判定依赖
-- completion 期采集的 I/O evidence）——batch 决策期的分类是唯一权威，
-- promotion 只读 row。additive 列（spec §4.6 纪律：不重建 R1 表）。
ALTER TABLE kernel_tool_batch_items ADD COLUMN permission_class TEXT;
