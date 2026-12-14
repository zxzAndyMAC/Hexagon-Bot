# R2-FLIP 件 4：回退面缺口报告（owner 裁决项）

发布翻转后回退路径的现状盘点与 dogfood 窗口期可接受性评估。
**不建 UI surface**（PM 边界）——本档是裁决输入不是既成方案。

## 现状盘点（机验事实）

| 面 | 事实 | 证据 |
|---|---|---|
| 回退的唯一机制 | `Workbench::set_kernel_mode("off")`（kernel_seam.rs）——写 mode_r2='off'+in-flight 空时自动 boot-scan-shutdown 维护扫描 terminalize 残留 | 方法本体+`set_kernel_mode_flip_off_triggers_maintenance_reconcile` 测试 |
| IPC/UI 暴露面 | **零**——set_kernel_mode 无任何 Tauri command/UI 入口（全仓 grep 实证） | `grep -rn set_kernel_mode src-tauri ui` 空 |
| 当前实际回退路径 | owner/代办者手写 SQL：`UPDATE kernel_runtime_modes SET mode_r2='off' WHERE project_id='p1'` | — |
| dogfood 保险丝实证 | mid-flight flip-back 语义连续已证（件 2 测试） | kernel_seam_tests `flipback_midflight_...` |

## 手写 SQL 回退的三个诚实缺口

1. **维护扫描旁路**：set_kernel_mode(off) 不只是写行——in-flight 空时自动
   触发 boot-scan-shutdown terminalize 幽灵残留（spec §4.2(b) 三层触发
   之 flip 层）。手写 SQL 只写行不做扫描：若翻转期间有 kernel runtime
   死亡留下的幽灵预占，回退后它们**继续全额计入 union 预算投影**——
   owner 体验到「切回去了怎么预算还是满的」糊涂账。补救=手动 reconcile
   （`reconcile_kernel_residues` 同样无 IPC 暴露=同样手写路径不可达，
   只能等下次 kernel boot 或再 flip on/off 经 API）。
2. **写并发与审计面**：WAL 下外部 sqlite3 直写与运行中 app 并发写是
   有界竞争（单行 UPSERT 瞬时报锁概率低但非零）；且直写updated_by
   不受控（除非显式写）——审计面混淆 owner 意图与应急操作。
3. **可发现性**：回退路径不存在于产品内任何文档/界面——dogfood 中
   真需要回退的时刻是高压时刻，「翻出本档抄 SQL」的 MTTR 与「按一个
   按钮」差一个量级。

## dogfood 窗口期可接受性评估（owner 裁决输入）

**支持可接受（不建面）的论据**：
- owner 是技术用户且全群 bot 可代办——「帮我回退 hexagon kernel」一句
  话即可由 bot 执行正确序列（写行+核 in-flight+必要时长 rebooot 触发
  维护扫描），实际 MTTR 分钟级；
- spec §6.5 保证语义连续（件 2 已实证）——回退本身不造成数据损伤，
  缺口只在操作便利性与残留会计面；
- dogfood 是单 owner 单窗口期，建 IPC/UI 面的成本与窗口长度不成比例。

**支持建最小面的论据**：
- 维护扫描旁路是**会计正确性问题**不只是便利问题——幽灵残留计入
  union 影响 cap 判定，糊涂账在 dogfood 数据里污染密度监测判读；
- 高压时刻手写 SQL 的错误率非零（写错库/写错词表值被 CHECK 拒后
  无措）。

**最小面选项**（若 owner 裁决要建，成本序）：
1. **Tauri command 暴露 set_kernel_mode**（约 20 行壳层转发+read/control
   分组登记）——bot/CLI 可经 IPC 调用正确序列含维护扫描，无 UI；
2. UI 入口（item 26 领域，本批不做）；
3. 维持手写 SQL+本档补救流程文档化（零成本，接受缺口）。

**提案**（供裁决非结论）：选项 1——成本一行命令注册，消除会计旁路
缺口，不侵 item 26 边界。若裁决不建，本档即补救流程文档。
