# R2-FLIP dogfood 审批密度监测（件 3 交付）

发布翻转（rearch-r2-spec §194(b)）后 owner dogfood 的审批密度监测方案。
仪表=`scripts/dogfood-density.sh`（只读 SQL 提取，无 UI——item 26 领域外）。
本档=监测节奏建议+中止判据提案（owner 裁决项，非既成纪律）。

## 数据源设计与诚实边界

| 面 | 源 | 理由 |
|---|---|---|
| kernel 纪元 ask 密度/分布/裁决延迟 | `kernel_permissions`（权威账本） | state 五词表 pending/approved/denied/expired/cancelled+双时间戳同表；**不读 events 导出投影**——投影是 UI 读模型有 lag，监测读投影=可能粉饰 |
| kernel 纪元 turn 基数 | `kernel_events kind='turn_admitted'` | asks/turn 比率的分母 |
| legacy 纪元（治理 turn 仍 legacy-only） | `pending_questions kind='permission'` | 共存期双纪元并存，只看 kernel 面会漏治理密度 |
| 路由证据 | `kernel_runtime_modes` effective+updated_by | 监测期确认翻转在位/审计谁写过行 |

未覆盖面（诚实清单）：(a) remember_shape 规则命中后的静默放行不进密度
（设计如此——密度下降正是 remember 的价值，但**规则膨胀本身**需另行
监测，未建）；(b) deny 后模型行为质量（是否陷重试循环）不在本仪表；
(c) 多项目密度聚合——逐项目独立 db，跨项目汇总需逐个跑脚本人工合并。

## 监测节奏建议（提案，owner 裁决）

- **dogfood 第 1-2 天**：每次自然工作会话结束跑一次（约每天 2-3 次）。
  重点看 asks/turn 与 pending 积压——翻转初期最大的风险是规则未建时
  ask 洪水打断心流。
- **第 3 天起**：每天一次。密度曲线稳定后（asks/turn 连续 3 天无上升）
  降为每周一次+事件驱动（感觉烦时随时跑）。
- **每次发布窗口收尾**：7 天窗跑全量，作为「保留/回退」裁决输入之一。

## 中止判据提案（触发回退评估，非自动回退）

| 信号 | 阈值提案 | 理由 |
|---|---|---|
| asks/turn 中位（kernel 纪元，24h 窗） | **>1.5 连续 2 天** | remember 规则积累应使密度随时间下降；持续高位=规则机制失效或 kernel 判定过保守，owner 体验实质劣化 |
| pending 积压平均年龄 | **>30 分钟**且非 owner 主动搁置 | approval 是阻塞性体验，积压老化=裁决回路被淹没 |
| expired 占比 | **>10%**（24h 窗） | 过期=ask 提出后无人处理自动失效，说明密度已超 owner 带宽 |
| denied 占比突变 | 单日 >30% 且非有意审计行为 | 可能表示 kernel 提议面与 owner 意图系统性错位 |
| 零 ask 连续 2 天（有实际工具使用前提下） | 反向警报 | 密度归零不是目标——可能是 permission 毕业链路失明（该问的没问），安全边际丢失 |

触发任一即进入**回退评估**（不是自动 flip-back）：owner 按 §6.5 随时
可切 off 且语义连续（实证=kernel_seam_tests
`flipback_midflight_kernel_turn_completes_and_reentry_idempotent`）。
评估输入=本脚本 7 天窗输出+体验主观账。回退路径实证见
`notes/r2-flip-rollback-evidence.md`（件 2 交付档）。

## 用法

```bash
# 默认：当前目录项目的最近 24h
scripts/dogfood-density.sh
# 指定库与窗口
scripts/dogfood-density.sh /path/to/project/.hexagon/state.db 72
```
