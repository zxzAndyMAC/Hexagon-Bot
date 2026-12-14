# R2-FLIP 批次交付报告（草稿——待全量绿后回填执行面）

状态：施工中草稿。各节【待回填】处以最终 HEAD 执行结果回填后交付 PM。

## 件 1 翻转实现（spec §194）

- **决策**：存量项目处理采用**显式批量写行**（可审计可回滚）——非解释变更。
  落地形态为 lazy 批量：项目打开漏斗（Workbench::open / setup open_existing /
  lib.rs open 路径）与新项目创建成功路径统一调
  `api::kernel_seam::release_flip_default_write`——无行时写
  (mode_r2='internal_kernel', updated_by='release-flip')，有行时幂等 no-op。
- **设计理由**（注释在案）：打开即写使全量存量项目在首次打开时获得审计行；
  有行不动=人工 flip/回退不被覆盖；ON CONFLICT DO NOTHING 防双开竞态。
- 合同未遇歧义（§194 字面明确），未升级架构师。

## 件 2 回退路径实证

- 已有覆盖审计：`flipflop_budget_prevents_whipsaw`（预算消耗形态）+
  `p105_switchback_legacy_operational`（单行 seam 测试）已部分覆盖。
- **新增实证**：`flipback_midflight_kernel_turn_completes_and_reentry_idempotent`
  ——模型 HTTP 在飞点 flip to off，验证 in-flight kernel turn 完整收尾+
  re-entry 幂等。**首跑 RED 抓获两件真生产 bug**（详见
  notes/r2-flip-rollback-evidence.md）：
  1. exporter 投影 events 行无 root_turn_id 收束链→幻影 inflight→
     inflight_conflict READ 面防混线穿越修复
  2. legacy 反向串行闸 mode guard 在 flip-off 后失效→guard 移除+
     回归测试 off_mode_legacy_admission_still_blocked_by_kernel_inflight

## 件 3 dogfood 审批密度监测

- 交付 `scripts/dogfood-density.sh`（sqlite3 直查，零依赖）：
  kernel asks 按状态/小时/turn 分布、decision 延迟、top tools、
  pending backlog、legacy pending_questions 对照、mode 证据节。
- 合成库端到端验证在案。监测节奏+中止判据提案详 notes/r2-flip-dogfood-monitoring.md（owner 裁决项）

## 件 4 回退面缺口报告

- 现状回退=手写 SQL 单语句（owner 技术用户+bot 可代办），dogfood 窗口期
  **评估为可接受**，理由与风险边界详 notes/r2-flip-rollback-gap-report.md。
  owner 裁决项呈述，未擅自建 UI surface。

## 执行面【待回填】

- 全量 lib/cargo test、npm run check、npm test 结果
- fast-forward 合并 main + main 顶端复跑结果
- push 远端
