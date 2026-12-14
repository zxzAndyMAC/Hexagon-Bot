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

- HEAD `f1e28800`（初绿）/`fd376bc6`（docs 后），kernel_seam_tests **18/18 PASS 5.54s**
  （含本测试+反向闸回归+release-flip 单测）——/tmp/r2flip-target 编译，
  cargo test -p hexagon-core --lib api::kernel_seam_tests
- **红绿倒置验证在案**：本测试首跑 RED（inflight_turn_exists:a0）→
  机制级归因两件真 bug → 修复后 GREEN——测试有牙证据链完整，
  非一次性写绿。

## 捕获叙事（批次最高价值面）

本测试首跑即红抓获**两件 dogfood 首日必爆的真生产 bug**——保险丝
实证在建成前先行兑现：

1. **幻影 inflight 防混线穿越（READ 面）**：exporter 投影 events 行
   永无 root_turn_id 收束链（execution_self 触发器只对 execution_facts
   非空的 legacy 原生行点火），kernel turn 完成后投影 turn_started
   永久无收束→同 agent 一切 admission 永久 typed inflight_turn_exists
   拒绝。dogfood 形状=每 agent 第二个回合必死。修复=inflight_conflict
   events 扫描加 source 排除（kernel 持有归 kernel_turns 权威承载），
   spec §4.3 防混线纪律的 READ 面 enforcement（B3 补遗登记）。
2. **legacy 反向串行闸 mode guard 洞**：flip off 后 kernel in-flight
   turn 终身 kernel-owned 继续跑（§4.1 turn ownership freeze），但
   legacy admission 的 kernel 侧检查以 effective_mode==internal_kernel
   为前置——off 即跳过=同 agent 双侧并发真洞。修复=guard 移除
   无条件读 kernel_turns。回归=off_mode_legacy_admission_still_blocked_by_kernel_inflight。

两件的共同教训：**spec 明文的时序语义（turn ownership freeze）在
guard/扫描的缺省假设里腐蚀**——「off=kernel 无持有」「events 行=
operational 对象」都是翻转前成立的隐含假设，翻转语义引入后静默
失效。这正是 invariant 转化候选的同族标本（两侧覆盖逐表一致族）。
