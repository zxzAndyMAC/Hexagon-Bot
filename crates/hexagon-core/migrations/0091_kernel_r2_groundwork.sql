-- R2-SPEC v1.5 §7/§4.1：R2 schema 地基。纪律继承 0090：只 additive——
-- 新列（nullable 或带 default）/新词表登记；不重建 R1 表、不改 legacy 表。
--
-- 设计裁定（spec §7 「新词表值用新列/新表表达，不重建 R1 表……优先考虑
-- additive 列表达状态细分」在 runtime_modes 词表扩展的应用）：
-- kernel_runtime_modes.mode 的 CHECK ('off','shadow_fixture') 不含
-- internal_kernel，而 SQLite 不能 ALTER CHECK——表重建被 spec 否决。
-- additive 路径：新增 nullable 列 mode_r2，词表为 R2 全集；有效 mode =
-- COALESCE(mode_r2, mode)——R1 行（mode_r2 NULL）语义不变，纯 additive。
-- 写入侧纪律（P5 路由实现时执行）：R2 时代写 mode_r2；mode 列保留 R1
-- 词表原值作向后读取兼容。P5 设计冻结可复核此形状；additive 列无害化。
ALTER TABLE kernel_runtime_modes
  ADD COLUMN mode_r2 TEXT CHECK (mode_r2 IS NULL OR mode_r2 IN ('off','shadow_fixture','internal_kernel'));
