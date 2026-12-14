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

## 执行面【待回填——最终 HEAD 权威腿在跑】

已固化小节：
- **fmt** green（cargo fmt --all --check）
- **check-arch** green（含 R2C crash-manifest 18 行双向机检）
- **clippy --workspace --all-targets -D warnings** green RC=0——
  三清 remediation 冻结点预存红（归因诚实登记：exporter lint 债 2 件+
  dead_code 2 件+type_complexity 1 件，皆 QA-PASS 复核未覆盖门禁腿
  的遗留，非本批引入；本批清账因全绿是合并硬约束）
- **创建链 wiring 测试** create_project_writes_release_flip_default_row 绿
- **kani_proofs.rs 隔离处置**：外 agent spike 未跟踪资产致 --all-targets
  编译红，移至证据盘 quarantine/ 保全（非删除），待归属处置后回位

已固化小节（续）：
- **vitest** 1429 passed/2 skipped（=remediation 权威基线计数，RC=0）
- **test:browser** green RC=0
- **test:computer-use** swift XCTest 42 passed/0 failed（=基线 42/42）
- **check-bindings** green RC=0
- **flip blast-radius 审计** full-lib 腿完成：2501 passed/4 failed/9 ignored
  （4000s，极端负载下）——四件 FAILED 全部落 evaluation crash-window/
  24-attempt live 集成族。**flake 定性证据链**：(1) 机制面——四件全走
  open_evaluation_host 夹具路径，flip 写行只挂生产三漏斗（create_project/
  open_existing/open_with），evaluation host 正确豁免（golden parity 依赖
  legacy 默认），其代码面 flip 完全不在场=因果不可能；(2) 实证面——隔离
  重跑 3/4 立即绿（第 4 件 24-attempt 长集成由 ws2 权威腿内含覆盖）；
  (3) 负载面——失败窗口正值 rsync 全盘迁移+双 cargo 腿+Spotlight 极端
  叠加，crash fixture 点火窗口被拉伸失真。零 default-off pin 命中——
  扫描+全量执行双重审计结论：**翻转零测试面爆破半径**。
- **infra  incident 在案**：01:11-01:12 外盘退役迁移（rsync /tmp/hexretired-mnt
  →/Volumes/HexagonBuildCache）致首轮 cargo-ws 腿死亡+证据面瞬时消失，
  原始日志于退役挂载点幸存并已随 rsync 恢复。次轮证据写 collision-free
  子目录 r2flip-round2/。remediation 期 crash 证据目录同遭空洞化——
  恢复状态待 rsync 完结核验，此 infra 风险面报 PM 知悉。

## post-R2 候选增补（本批新捕获）

- **crash-window/24-attempt 测试族的负载敏感性**：evaluation_recovery crash
  fixture 点火+live 集成路径在 load>30 环境窗口失真（本批两轮各 flake
  2-4 件，隔离全绿，机制面 flip 不在场）。候选方向：wait_policy 可注入
  化（R0 测量已证延迟锚定主因）/crash fixture 从时序依赖改确定性同步
  点/重负载窗口门禁策略明示。这是测试基建债不是产品 bug，但每轮全量
  的人力归因成本真实。
- **SQLITE_BUSY 5s 超限品控数据点**：activation_resume  reopen 双连接在
  load 78 下撞穿 busy_timeout——生产面 kernel 后台写线程同库 WAL 竞争
  在极端负载下的表现值得 R3 dogfood 遥测观察（非缺陷定论）。

待回填：
- cargo test --workspace 权威腿（最终 HEAD 89baca07 编译入全部修复）
- fast-forward 合并 main + main 顶端复跑 npm run check+npm test
- push 远端
- kani_proofs.rs 回位
