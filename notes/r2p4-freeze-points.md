# R2-P4 设计冻结点（开工裁决，spec v1.5 §5 授权范围内）

冻结人：核心后端与引擎工程师；日期：P4 开工。三冻结点按 memory 计划成文。

## F1：ExpireLeaseScan 并入 ScanRecovery（不独立 command）

理由：lease expiry 分类与 recovery scan 是同一不变量扫描的两个面向
（supersede/outcome_unknown 都源于 lease 生命周期终了）；单扫描循环
保证「同一 attempt 不被两个扫描器竞争分类」结构性成立，且复用现有
startup+周期触发链无需新调度面。scan_wall_ms 由 caller 盖章的纯性
纪律不变。独立 command 被否决：双扫描器引入分类竞态面却无对应收益。

## F2：cancelling 态 heartbeat 收紧常数 = 10s

spec §5.2 建议区间 10-15s 取下限。依据：worker heartbeat 节奏秒级，
10s=多个连续 heartbeat 缺席的保守证据面；cancel 是 owner 显式意图，
响应性优先于对在飞 worker 的宽限；方向 fail-closed（过早 expire 有
start-witness 契约保底分类 outcome_unknown 不盲重放，过迟则 owner
等待成本）。常数经 frozen resolution 注入可测。

## F3：bash 输出 canonical 词表 = legacy run_oneshot 输出形状镜像

原则冻结：completion observation 的 stdout/stderr/exit code/truncation
键集合与截断上限逐键镜像 legacy `sessions::run_oneshot` 输出（执行面
豁免不延伸至观察面——canonical 化是 kernel 原生词表但形状 parity）。
实施第一步是行级取证 run_oneshot 输出构造点，逐键登记后进 canonical
折叠器；任何 kernel 侧新增键视为分歧须登记。
