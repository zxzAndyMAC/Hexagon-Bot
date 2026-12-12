-- R2-P4 cancel（spec §5.2）：cancelling 是 turn 生命周期的正交事实不是
-- 状态词表成员——0090 CHECK 约束不可 additive 扩展（SQLite 不支持改
-- CHECK，重建表违背 spec §7 additive 优先，OBS-T2-1 同型先例）。
-- cancel intent 一旦 commit 不可撤销，列 presence 即事实；值=committing
-- event seq 取证。decider 全部前向转移闸读此列（complete_model/
-- complete_tool promotion/closeout），scan 收紧（F2）同源。
ALTER TABLE kernel_turns ADD COLUMN cancel_intent_seq INTEGER;
