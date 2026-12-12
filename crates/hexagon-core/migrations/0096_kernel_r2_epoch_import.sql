-- R2-P5b epoch import（spec §6.2）：legacy messages 会话历史的 normalized
-- projection——形状是投影表不是伪造事件（rearch-design §3.2：不把旧事件
-- 伪装成新粒度事件）。writer 在 epoch fact 同事务内从 legacy messages
-- 机械拷贝（决策面无自由裁量=全量投影，故不进 decider evidence 通道；
-- 拷贝与静窗复核同锁原子，无 snapshot 陈旧洞）。provenance 标记
-- epoch_import，dynamic tail 不在其中。消费面=kernel prompt materialize
-- 的 context 连续（§10.5 对拍闸前随 prompt 注入缺口闭合接线）。
CREATE TABLE kernel_legacy_messages (
  project_id TEXT NOT NULL,
  import_seq INTEGER NOT NULL,
  legacy_message_id INTEGER NOT NULL,
  author TEXT NOT NULL,
  body TEXT NOT NULL,
  tokens_json TEXT NOT NULL DEFAULT '[]',
  created_at TEXT NOT NULL,
  provenance TEXT NOT NULL,
  epoch_event_seq INTEGER NOT NULL,
  PRIMARY KEY (project_id, import_seq)
);
CREATE INDEX idx_kernel_legacy_messages_project
  ON kernel_legacy_messages(project_id, import_seq);
