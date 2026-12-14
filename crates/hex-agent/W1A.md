# W1W-AGENT 离线接线与验收

固定基线 `204f805421bbc73b9ad048096a332f74903df4f8`。两个包各自只依赖一个工作区包 `hex-core`。驱动采用宿主推送的有序事件，没有网络客户端、进程启动、Keychain 或数据库写入。离线示例只使用合成数据。

## daemon 最小接线

每个会话、Bot、Turn 独占一个 `TurnRuntime`。宿主在单写者事务内校验成员版本、停止墓碑、策略、预算、工作区、未决动作和已就绪的后端。示例中的 `initial` 由 `SwitchoverState::new` 创建，`spec` 和 `accounting` 由宿主根据首个 StartAttempt 准备，时钟从 0 开始。正式代码在收到已提交的启动效果后才签发运行引用。

```rust
use hex_agent::{Attribution, FakeAgentBackend, OpenSpec, Result, RuntimeHost, Session, TurnRuntime};
use hex_core::{DecisionInput, SwitchoverState};

fn launch(host: &mut dyn RuntimeHost, initial: SwitchoverState,
          spec: OpenSpec, accounting: Attribution) -> Result<(TurnRuntime, Session)> {
    let mut lane = TurnRuntime::new(initial);
    lane.control(host, DecisionInput::Start)?;
    let driver = FakeAgentBackend::quota_429(100);
    let session = lane.open(host, &driver, spec, accounting)?;
    Ok((lane, session))
}

fn on_timer(host: &mut dyn RuntimeHost, lane: &mut TurnRuntime,
            session: &mut Session) -> Result<()> {
    let now = host.now().as_u64();
    session.tick(&mut lane.port(host), now)
}
```

- 宿主实现 `ResourcePort + AgentHostPort + RuntimeHost`。可运行的最小宿主见 `tests/support/mod.rs` 的 Host、spec、attribution、start。离线示例用确定性熵。正式宿主用可靠熵一次引导 `PlatformHandlePair`，只提供同对的 verifier。RunRef 和可选 SecretHandle 必须通过配对验证，且 run 的 host_id 必须一致。只有 HTTP 请求将句柄交给宿主。claim_start 在已预留的 run 上核验凭据目标、胶囊水位和可见性、版本、引擎指纹、策略及预算，原子消费启动权。send 在实际提交时重验全绑定。凭据值和进程环境只在平台内注入，禁止记录 OpenSpec、请求体、事件原文、工具参数或终端流。
- `RuntimeHost::commit` 在同一事务比较完整栅栏、保存状态与事件序号并登记 outbox。提交前不执行效果。用 `DomainEffect::EmitVisibleText` 追加正文，原始事件只作协议证据，禁止二次拼接。按群单写者分配全局 seq，按回复位管理可见草稿，切换时将中断草稿折入 `CanonicalSession::fold_partial_as_superseded`。core 记录的 emitted_visible_text 是已发出事件的历史，不等于最终回复。通知与正文分离。
- 只有传给 `lane.port(host)` 的 feed、eof、tick、cancel 进入运行时。原始 `AgentDriver::open` 和 `AgentHostPort::emit` 供单独协议探测或回放。宿主有界串行投递，取消与截止优先。任一 CAS 或 I/O 失败都要收口对应 run，按持久化记录核验后恢复，禁止复用已消费的启动权。每次传输重试留在同一 attempt，更换 request，按 core 的 ScheduleRetryTimer 到时投递 Tick。
- `FakeAgentBackend::demo(0, scope, true)` 在 100、200、600、700 毫秒依次给出正文及用量、工具意图、正文及用量和估算额度、明确原因 429。传 false 即正常结束。宿主推进虚拟时钟逐次调用 on_timer。真实路径为 Session → LanePort → TurnRuntime → `SwitchoverFsm::step(DriverFailed)` → CancelAttempt / PersistStartIntent。宿主取消旧 run 并确认清理后，向 control 传 `CleanupConfirmed { partial_opaque_cleanup: false }` 和 `Activate`，只为新的 StartAttempt 生成下一份 spec、胶囊及归因，再调 open。禁止提前启动或自行计算下一槽。旧 Session 仍经同一 lane 的 port 处理，只有绑定的费用和回执可补记。手动切换使用带 expected_epoch 的 ManualSwitch。清理不完整、Opaque 操作未核验时不得确认安全，先只读核验。PGID、回收证明、崩溃恢复与幂等 outbox 由 daemon 提供。
- 工具意图尚未取得授权。宿主逐帧处理，先按白名单验证 schema，将请求映射为稳定 ActionKey 和 ActionFingerprint，参数摘要为序列化 JSON 的 SHA-256。再对当前运行的请求调用 `TurnRuntime::execute_once`。ToolPort::decide 必须核验跨 Bot 共享任务账本并用 AuthorityPair 签发、验证、消费与 key、指纹和代际绑定的一次许可。提交 Dispatching 后 ToolPort::execute 才能在同一授权边界内提交外部动作。未知结果转 OutcomeUnknown 与 Reconciling，阻止依赖写入。confirm 只接受与原派发、key、action_id 一致的只读核验回执。保存回执后才能由宿主确认 ReconciledSafe。重启时从宿主持久化的动作绑定恢复核验，不能仅凭新建 TurnRuntime 重建外部事实。
- 原生 ACP/CLI 仅观察自执行工具，执行模式 Opaque。ACP 的 Rpc 逐行写入，保持 stdin 开启直到匹配数值 initialize ID 或超时。未就绪仅握手，初始化成功不会认证，权限请求返回 cancelled。仅在 BackendBinding::check_resume_eligibility 返回 ReuseNative 时设置 load_session，落后先按可见 seq 补齐并 ack_backfill，否则重建。CLI 按宿主核验的安装指纹与版本选取 CliVersion，按 args 和 stdin 启动并增量 feed JSON。HTTP 使用 DirectLlmBackend 的固定端点、方法、body 和头部，由宿主绑定账号、注入凭据，先 headers，再逐段 feed SSE，最后 eof。传输层负责取消、限流和清理。PTY 只显示，退出为 Unverified。

## 基线 API 差异与拒绝规则

| 边界 | 映射及限制 |
|---|---|
|TurnDispatch|core 没有同名结构。组合 FencingToken、BackendId、AttemptId、RequestId、MemberVersion。slot 是 FallbackChain 的 usize 下标。运行时交叉检查 lane、槽位、后端、成员版本和重试身份。|
|AgentBackend|公开类型即 core 领域对象。AgentDriver 是 I/O 适配接口。InstallationAxis、AuthAxis、ProtocolAxis、SessionReadyAxis 分开保留，以 is_dispatch_ready 为准。DirectLlm 没有独立协议枚举，使用 Unknown，明确 Incompatible 拒绝。Fake 不引入新协议。core 每个 lane 仅一个 ExecutionMode，拒绝在同一运行时改变模式。|
|Fault|即 FailureSignal。仅关联的结构化控制字段可构造，Retry-After 秒换毫秒，超大值饱和。由 classify_failure 统一分类。明确 insufficient_quota 切换并跳过同池，裸 429 或冲突证据暂停探测，预算门禁不切。仅 EOF、协议坏帧、截断和未验证停止不推断额度。|
|胶囊和回执|直接使用 HandoffCapsule、EffectReceipt。verify_capsule 校验摘要、版本和宿主 SecretRedactor，检查 lane 和源代际，未决动作拒绝。仅渲染批准字段，省略原始 payload、工作区路径及环境。后继胶囊须包含本 lane 已提交的动作槽及结果摘要。追加式 FSM 对非前缀 Snapshot 返回 Conflict，无法安全变成增量时停止处理。|
|计量|将 RecordUsage 的 UsageDelta 交给 `hex_telemetry::usage::UsageProjector::ingest`，读取 core UsageRecord 和带符号差额。保留 Exact、ObservedLocal、Estimated、计费模式及原归因，Replay 不计费，缺样本 ID 进入 uncertain。非请求域先由宿主差分。拒绝身份冲突、低保真覆盖、越界计数及 core 无法累计的多桶增量，要求绝对终值。扫描文件的 Counts 只用于本机离线格式，标记 ObservedLocal，禁止将导入历史归给当前登录。|
|额度|Payload::Quota 仅交在线平面。将 core QuotaSnapshot 与宿主确定的 Metric 送入 `QuotaBook::ingest`。BillingScope 的 pool_id 须纳入项目、计划、模型集合及 limitId，account_key 由宿主给出不含原账号的稳定作用域键。未知归属、非 Exact 或非权威降为 SoftWarn。parse 将 Unix 重置时间按同刻 wall / logical 时钟换算，窗口按半开区间处理。只有新鲜且明确 HardStop 的耗尽证据影响下一次预留，绝不中断活动请求。|
|协议与展示|基线 hex-protocol 的 BackendOrthogonalState 不含独立 session_ready，QuotaSnapshot 是聚合展示值，不能逆推域事实。协议投影、SafeU64 越界拒绝、冷却倒计时和定价由 daemon 处理。保留所有源窗口和身份。|

## W1 行为证据与边界

下表的 runtime 测试位于 `tests/support/runtime.rs`，由集成测试 vectors 加载。回放使用合成外部 I/O。未运行真实账号、网络模型、系统探活、桌面或 UI。

|编号|生产入口和离线证据|宿主与未实测边界|
|---|---|---|
|W1-01|is_dispatch_ready、Session、readiness_capsule_and_handshake_fail_closed、A01–07|安装定位、3 秒冷启动、首联入口|
|W1-02|HandoffCapsule 与 WorkspaceScope，M04、fake_composition_and_scoped_memory_use_core_contracts|真实路径解析、目录拖放|
|W1-03|MemoryDistiller::extract、reviewed_entry、MemoryLedger，M02–05|后台调度、证据审查、持久水位与真实提炼质量|
|W1-04|quota_429_drains_before_next_slot_and_reuses_receipt、http_control_uses_real_fsm_and_paired_handles、F01–05|真实限流、进程回收、持久事务、行内提示|
|W1-05|execute_once、confirm、uncertain_write_blocks_replay_until_correlated_confirmation、W01–06|实际工具权限与目标核验|
|W1-06|control、opaque_acp_and_cli_stream_through_runtime_and_pause_on_partial_cleanup、F08–09、F11|原生会话补齐传输、空闲选择与 UI|
|W1-07|BotComposeWithAi::compose、AssemblyDraft，M01 与 Fake 草案测试|受限结构化响应完整验证后返回，实时预览、人工编辑和创建事务由宿主负责|
|W1-08|group_switch_fences_old_stream_while_peer_continues、F06、F10、core UserWave|群成员鉴权、持久全局 seq、真实并发|
|W1-09|speed、first_text、UsageProjector、QuotaBook、T01–15、pause_excludes_ten_seconds_from_live_rate、bare_429_pauses_and_estimated_full_quota_never_switches|首段可见时间以 first_text 为准，延迟上报 token 时速度只在有计数后可用。真实价格、微卡和图表由宿主处理|
|W1-10|retry_keeps_attempt_rotates_request_and_fences_old_cost、core 不变量与编译负例、两包 Clippy|UI Token 与键盘验收不在本票范围|

## 账本与计时

宿主按授权目录枚举并向 local::Scanner::scan 传规范文件路径和独立缓存目录。Claude 取 assistant 的 message.usage，Codex 只取 event_msg/token_count 的 last_token_usage。Gemini 支持会话 messages 和逐行 gemini 记录。OpenCode 读取旧消息 JSON、message 与 session_message，按消息 ID 覆盖迁移副本。Antigravity 读取 usage 缓存格式与 gen_metadata 的 protobuf 计数投影。参考 [Token Monitor 对两平面的划分](https://github.com/Javis603/token-monitor/blob/b38556aff3/docs/providers/antigravity.md) 和 [Tokscale 的生成记录字段](https://github.com/junhoyeo/tokscale/blob/f0573fb48262fed38e24185b09d2a2f4b961735c/crates/tokscale-core/src/sessions/antigravity_cli.rs)。

JSONL 按 inode、大小、mtime、已消费偏移和边界摘要增量扫描，每次至多 64 MiB，行上限 8 MiB。半行留到后续读取。发生修改的 JSON、数据库与压缩文件重新解码并按稳定键输出变更。数据库快照上限 512 MiB，已提交 WAL 覆盖上限 128 MiB，WAL 只随主文件扫描或周期复查，禁止监听 WAL、SHM 或缓存。只读文件解析器不执行 SQL。Zstd 最多 32 MiB 输入、64 MiB 输出、4096 帧。提交 Checkpoint 时须一起提交 Change 的旧值和新值。无请求 ID 时的指纹只供本机同源去重，不能证明和在线请求同一，禁止自动归到当前登录账号。文件消失不自动撤销已入账历史。仅检验了列出的格式，未验证其他版本、加密库或真实在写库的一致性。

每请求单独创建 timing::Generation。Visible 输入首个非空可见正文起的累计输出，BlockingTool 只表示确实阻塞生成的调用。并行工具不会关表。按设备与同源计数代际分别持有 TimedRate。其成对差分只能作为本地估算。

## 可复核证据

原附件 SHA-256 为 `4e9ec8c161f6d32d2d7b941af7cfa1d486d0e236cd22fde244ac4843905fec07`。精简后的同一份 JSON 位于 `tests/fixtures/z0-agent-vectors.json`，与原件解析结果相等。两个集成测试分别检查全量编号、重号、空断言和事件解析。每个小写编号是独立的 Rust 测试，完整比较结果对象。

|编号|条数|预期字段|验证层|
|---|---:|---:|---|
|A01–07|7|18|ACP、CLI、PTY 与 HTTP 适配器|
|E01–10|10|20|控制信号分类和策略限制|
|F01–11|11|36|Fake 驱动、胶囊与core reducer的切换、故障及群事件|
|W01–06|6|12|动作门禁、迟到回执和core 动作账本|
|M01–05|5|13|草案、去噪提炼与core 草案、工作区和记忆账本|
|T01–15|15|36|遥测计量、计时、归属、额度。使用 core PoolBudget 验证预留|
|合计|54|135|hex-agent 39 条，hex-telemetry 15 条|

两个包各持一份相同 JSON，独立编译与回放。原 54 条向量和 25 项回归保留，新增 10 项 agent 集成测试、4 项编译负例和 2 项遥测测试。合成 SQLite 夹具在隔离目录内读取，committed.wal 仅用于恢复已提交记录。运行前按本机授权配置外盘构建、缓存和临时目录。

```sh
nice -n 15 cargo check --workspace --all-targets --locked
nice -n 15 cargo clippy --workspace --all-targets --locked -- -D warnings
nice -n 15 python3 scripts/check-workspace-dag.py
nice -n 15 cargo test -p hex-agent -p hex-telemetry -p hex-core --locked -- --test-threads=6
```
