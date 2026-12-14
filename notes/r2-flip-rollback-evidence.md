# R2-FLIP 件 2：回退路径实证（owner dogfood 保险丝）

spec §6.5「回退不可逆点：无」的产品兑现证据。dogfood 期间 owner 随时
可切回 off——本档证明这不是只有 spec 宣言。

## 证据本体

测试：`crates/hexagon-core/src/api/kernel_seam_tests.rs`
`flipback_midflight_kernel_turn_completes_and_reentry_idempotent`

## 覆盖形状与既有覆盖的关系

| 面 | 覆盖 | 出处 |
|---|---|---|
| terminal 后切回+两纪元时间线连续 | 既有 | `p105_switchback_legacy_operational_with_kernel_era_rows`（R2 批次） |
| **mid-flight flip**（模型效应在飞中 owner flip off） | **本测试新增**——既审结论：R2 批次无此覆盖，保险丝缺口 | 本测试 |
| in-flight 非空时 flip off 不触发维护扫描 | 既有（编排判别） | `set_kernel_mode_flip_off_triggers_maintenance_reconcile` |
| flip-flop 跨纪元预算相干性 | 既有 | `flipflop_budget_consumption_visible_across_mode_flips` |

## 断言清单（保险丝逐条）

1. **turn ownership freeze**：模型 HTTP 调用在飞中 flip off——turn 终身
   kernel-owned 跑完 terminal/finished，不随开关迁移不被杀。
2. **post-flip 路由**：新 admission 路由 legacy 不进 kernel 账本
   （kernel_turns 行数不增）。
3. **重复进出自幂等**：再 flip on，新 turn 回 kernel 路由且
   `kernel_epoch_committed` 计数恒 1——epoch 不重置不重复 import
   （§6.5 明文语义）。
4. **时间线连续**：两纪元行同表共存序不断裂（exporter drain 后）。

## harness 纪律注记

- 翻转点在 provider 模型调用体内执行（独立连接+busy_timeout 防 WAL
  假阳性）——模型效应在飞正是崩溃/翻转最关键窗口，比「turn 间隙
  翻转」严格更强。
- Workbench 非 Sync 不可跨线程共享——单线程+provider 内翻转反而
  更贴近真实时序，非 harness 妥协而是 harness 强化。

## 执行证据

（测试执行结果回填——含 PASS 轮次/耗时/HEAD）
