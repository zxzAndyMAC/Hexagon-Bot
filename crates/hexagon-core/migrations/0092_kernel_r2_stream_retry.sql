-- R2-SPEC v1.5 §7：P1 迁移（每包一个迁移文件）。纯 additive——nullable
-- 新列，不重建 R1 表。
--
-- retry_class 词表扩展（0091 mode_r2 同型路径）：in-turn transport retry
-- 是 spec §3.1.4 的 R2 新语义——同一 logical effect 下 attempt_no+1 的
-- live 政策重试，既不是 initial（有前置失败 attempt）也不是
-- not_started_redispatch（前置 attempt 已 started）更不是
-- same_resolution_retry（无 owner recovery 介入）。SQLite 不能 ALTER
-- CHECK，表重建被 spec 否决——additive 列 retry_class_r2 承载扩展词表，
-- 有效类 = COALESCE(retry_class_r2, retry_class)。写入纪律：新词表值只
-- 进 retry_class_r2；R1 三词表值仍写 retry_class 兼容列（投影读取侧
-- 统一 COALESCE——snapshot loader 已封装，无散点）。
ALTER TABLE kernel_effect_attempts
  ADD COLUMN retry_class_r2 TEXT CHECK (retry_class_r2 IS NULL OR retry_class_r2 IN ('initial','not_started_redispatch','same_resolution_retry','in_turn_transport_retry'));
