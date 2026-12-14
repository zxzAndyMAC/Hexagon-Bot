# W15-LIVE-AGENT 接线与验收

同步桥基于 `4debe0dcc30ce4af02fcf09a4c77340511b5959d`。沿用 [W1A 的宿主事务与动作账本](W1A.md)。两个 L1 在工作区内各自只依赖 hex-core。这里只交付库、离线验证与 D25 受限探针。生产路由、预算、凭据保管、订阅状态、权限、持久化与 UI 仍属宿主。

## W15-DAEMON-LIVE

`hex_agent::live::LiveTurn<'_, H>`（`H: LiveHost`）提供 `pub fn run_blocking(self, observed: &mut Observation) -> hex_agent::Result<Stop>`。daemon 在专用同步工作线程上创建并借用 lane 和 host，控制面和 SQLite 单写者保持可调度。不要在处理取消的同一个队列里阻塞。每次调用用锁定的 Tokio 1.54.2 创建一个开启 I/O 和时间驱动的 current-thread 运行时，直接 `block_on(self.run(observed))`。借用无需 Send 或 'static，daemon 无需引入 Tokio。同步回调必须有界，避免在回调中等待网络、外部进程或审批。

```rust
use hex_agent::{AgentDriver, Attribution, OpenSpec, Result, Stop, TurnRuntime};
use hex_agent::live::{LiveHost, Observation, TurnCancel};

// 控制面先把 control 按请求 ID 和完整栅栏登记，再把 worker 发给工作线程。
fn tokens() -> (TurnCancel, TurnCancel) {
    let control = TurnCancel::default();
    let worker = control.clone();
    (control, worker)
}

fn committed_start<H: LiveHost>(
    lane: &mut TurnRuntime, host: &mut H, driver: &dyn AgentDriver,
    spec: OpenSpec, attribution: Attribution, cancel: TurnCancel,
    observation: &mut Observation,
) -> Result<Stop> {
    lane.open_live(host, driver, spec, attribution, cancel)?
        .run_blocking(observation)
}

// 在控制面事务写入停止墓碑后调用。无需等工作线程下一次读包。
fn interrupt(control: &TurnCancel) { control.cancel(); }
```

`open_live` 收到预取消或已使用的令牌会返回 `Err(AgentError::Stale)`，不会提交传输。打开后、运行前或在途取消通常返回 `Ok(Stop::Cancelled)`。控制面先查本请求令牌，不能把所有 Stale 当成用户取消。已提交的协议终态在原生排空期间仍有效，迟到的取消只结束排空，不再发布第二个终态。宿主 CAS、清理和提交错误仍需单独处理。`Observation` 记录尝试提交、HTTP 状态及原生提示写入情况，不证明远端已执行或未执行。

运行时创建失败返回 `AgentError::Unavailable`，已进入 Tokio 则返回 `AgentError::Incompatible`，异步宿主继续使用 `turn.run(observation).await`。超时为 `AgentError::Timeout`，拒绝授权或回显为 `Denied`，非法帧为 `InvalidFrame`，正常解析的供应商错误保留 `Stop::Failed(fault)`。每次调用后丢弃运行时，关闭等待上限 100 ms。系统已启动的阻塞 DNS 查询不能强制打断，可能在返回后自行结束。桥本身不创建常驻工作线程。宿主在收尾时回收自身工作线程和取消登记。

1. 先提交 `lane.control(host, DecisionInput::Start)`。只消费已提交的 StartAttempt。用平台安全熵引导 PlatformHandlePair，按已预留的 run、账号、模型、端点、成员版本和胶囊签发 RunRef 及 HTTP 专用 SecretHandle。禁止把明文放入 OpenSpec、事件、环境或命令行。
2. `LiveHost: RuntimeHost` 复用 `AgentHostPort`。claim_start 原子消费启动权。send 只向本次 run 的有界队列写入 Outbound。bind 在检查签验对、当前栅栏、权限、预算、已固定安装或供应商与凭据绑定后，一次性返回 Transport。take 按 run 和完整 fence 重新检查并出队，无数据返回 None。切勿同时在 send 做网络提交。关闭后丢弃队列，取消只针对旧 run。
3. HTTP 用 `Transport::Http(HttpBinding::https(api, approved_endpoint, credential)?)`。完整 HTTPS 端点由宿主管理，禁止模型指定或从任意输入拼接。按协议注入敏感请求头，系统 TLS 校验，不跟随重定向，不使用代理、连接复用或客户端重试。HTTP 明文仅 `loopback` 数字回环地址与固定合成凭据。HTTP 头、URL、正文、工具参数、原始错误和子进程输出禁止日志、trace、附件或遥测。SecretRedactor 拒绝的摘要直接丢弃。回显防护按解析后的单个字段匹配，宿主仍须检查拼接后的数据和最终发布面。
4. Unix 原生驱动固定 `CliBackend(CliVersion::CodexExecV1)` 配 `Transport::Native(Installation::codex()?)`，或 `AcpBackend { initialize_id: 1, load_session: None }` 配 `Installation::agy()?`。仅支持用户本地固定安装，拒收自定义程序、argv、PID、环境。宿主先核验签名、版本、安装指纹及工作区，驱动在启动前复核规范路径和文件身份。不给原生后端 SecretHandle。CLI 只读沙箱、临时会话、忽略用户配置和规则。ACP 沙箱、关闭遥测，不宣告文件系统能力，拒绝权限请求，无自动认证、静默降级或自动恢复。对端仍有本机用户权限，沙箱参数和 cwd 不能证明完整隔离。需要强隔离时拒绝使用此入口。
5. `RuntimeHost::commit` 同一事务 CAS 完整栅栏，保存状态、事件序号与 outbox，再发布。实时路径复用 Session → LanePort → TurnRuntime → SwitchoverFsm。每个 chunk 到达即解析，保留 UTF-8、CRLF、跨包行、多行 data 的边界。每行和 SSE 数据上限 256 KiB，工具同时最多 64 个，增量参数合计最多 1 MiB。无协议终帧的 EOF 为 Interrupted，绝不能据此推断额度耗尽。
6. 在回调里将 `DomainEffect::EmitVisibleText { text, .. }` 的已去重增量发到事件通道，`RecordUsage { delta, late_fenced }` 交账本。按 `Payload::Terminal(stop)` 和 reducer 状态关闭本次尝试，按 `TurnTerminated` 发布 Turn 终态。函数返回值只用于收尾，不再拼接正文、扣费或发布终态。`ThinkingDelta` 单独处理。工具参数仅作进度，Intent 仍须验证并走 `execute_once`。

### 取消和清理

把同一 TurnCancel 的 clone 交给控制面。调用 cancel 原子置位并唤醒等待，优先中断连接、静默读取和管道写入。令牌一次性使用。丢弃未完成的 LiveTurn 会取消 lane。宿主在取消时也须写停止墓碑，在最终动作提交点重验，禁止用迟到帧派发工具或启动后继。未决写一律沿用 OutcomeUnknown 和只读核验流程。费用和回执按原请求栅栏对账。

Codex 从 stdin 读至 EOF。ACP 按 JSON-RPC 数值 ID 等待 initialize 和 session/new，提示及权限响应逐行写入。终帧后显式关闭 stdin，最多等待 3 秒排空并正常退出。失败、超时、取消和 Drop 走同一独立进程组清理。主进程在最后一次组信号之前保持未回收，避免 PID 复用。宿主必须保留默认 SIGCHLD 和独占 wait 权。TERM 宽限 30 ms，必要时 KILL，最多再查 600 ms。Drop 的这段同步等待应放在独立运行线程上。

从令牌读取 `group_exit()`，分别核对 leader_reaped、退出码及 group。仅 wait 成功且 killpg(PGID, 0) 返回 ESRCH 才确认组空。仍有成员为 Partial，无法确认则 Unknown。脱组后代与共享服务不在证明范围内，绝不按名称或历史 PID 追杀。无证明、部分清理、Opaque 副作用未核验时不得确认安全。按 core 的 Draining、CleanupConfirmed、Activate 顺序执行，只有新的 StartAttempt 可以开下一路。D25 不执行任何重试或切链效果。

### 协议与分类

- [OpenAI Responses](https://developers.openai.com/api/docs/guides/streaming-responses) 用 output_text 增量与完成快照、公开 reasoning_summary_text 和 function_call_arguments。Chat Completions 请求 include_usage，单选项 index 0，按 tool_calls.index 组装，等待 finish_reason 和 [DONE]。兼容 [DeepSeek Chat](https://api-docs.deepseek.com/api/create-chat-completion/) 的公开 reasoning_content 和缓存命中字段。
- [Anthropic Messages](https://platform.claude.com/docs/en/build-with-claude/streaming) 按 content_block 索引组装，思考只投递 thinking_delta，忽略签名。message_start 累计和 message_delta 终值按请求合并。Codex exec JSON 通常只提供 item 快照，TTFT 取首次可见消息，无法还原首个模型 token。[agy ACP](https://antigravity.google/docs/ide/extensions/acp/) 按会话过滤，usage_update 的 used 只表示上下文占用。
- [OpenAI 错误](https://developers.openai.com/api/docs/guides/error-codes) 和 [Claude 错误](https://platform.claude.com/docs/en/api/errors) 的状态码本身不证明永久耗尽。HTTP 错误正文及 200 SSE error 只解析关联的结构化 code、reason、type、metric。Retry-After 整秒、retry-after-ms 和结构化延迟取较大值，HTTP 日期不推断。裸 429、证据冲突或无维度限流进入 ProbeOnly，明确 RPM、TPM、并发为 Cooldown。529 overloaded_error 为暂时过载，交 core 有界重试策略，不标耗尽。可识别的明确 insufficient_quota、quota_exhausted、credit_balance_exhausted、organization_usage_limit_exceeded 包括 429 和 529 均按 QuotaExhausted 跳过同池。支出上限即使同属 QuotaExhausted 仍由 BudgetBlocked 阻断。自然语言、估算和裸 529 无权触发耗尽。
- 配置变更仅在 hex-agent 包内。复用锁定的 reqwest、Tokio、nix、zeroize、tempfile、getrandom。原 reqwest 未启用 TLS，启用 native-tls-no-alpn 以使用系统证书验证与 HTTP/1.1，Tokio process 提供安全异步管道。锁新增 TLS 跨平台传递依赖和 signal-hook-registry。无根清单或 L1 互依变更。

## W15-COMPOSER-LIVE

同步入口为 `hex_agent::live::compose_blocking<H: LiveHost>(lane: TurnRuntime, host: &mut H, request: DraftRequest, cancel: TurnCancel, observed: &mut Observation) -> hex_agent::Result<DraftOutcome>`。每份草稿独占并消费一个已经提交 Start 的 lane。使用单独的 AuthGate、预算和归因，在绑定前将非敏感 prompt 和草稿种类封入胶囊。禁止事后替换目标或复用会话。

```rust
use hex_agent::{Api, Attribution, HandoffCapsule, OpenSpec, Result, TurnRuntime};
use hex_agent::live::{compose_blocking, DraftBackend, DraftKind, DraftOutcome,
                      DraftRequest, LiveHost, Observation, TurnCancel};

// input 为本次新草稿的空白上下文，宿主在授权前填写并封存。
fn draft_prompt(mut input: hex_core::HandoffCapsuleInput, prompt: &str,
                kind: DraftKind) -> HandoffCapsule {
    input.goal = prompt.into();
    input.constraints = vec![kind.instruction().into()];
    HandoffCapsule::build(input)
}

// spec.prompt 是上面封存的胶囊，model 来自已获准的槽位。
fn generate<H: LiveHost>(lane: TurnRuntime, host: &mut H, spec: OpenSpec,
    attribution: Attribution, kind: DraftKind, model: String,
    worker: TurnCancel, observed: &mut Observation) -> Result<DraftOutcome> {
    let backend = DraftBackend::Direct { api: Api::OpenAiChat, model, max_tokens: 1024 };
    let request = DraftRequest { spec, kind, backend, attribution };
    compose_blocking(lane, host, request, worker, observed)
}
```

- `DraftKind::Bot` 只接收一个成员，`Group` 接收 2 至 16 个成员及群名。`spec.prompt.goal` 最多 2048 字节。Direct 的工具列表固定为空。Unix 也可选 `DraftBackend::Codex` 或 `DraftBackend::Agy`，按上文绑定安装，使用独立只读空目录，拒绝工具事件和写权限，要求退出码 0、leader 已回收且组空。宿主负责目录的独占、隔离和删除，无法保证隔离时不要授权原生后端。
- 正文仅在请求内按增量和快照合并，最多 64 KiB，最多 64 个文本项。私有草稿、思考和引用不进入宿主正文事件或 reducer 的可见历史。用量和协议终态仍实时提交，协议 Completed 不代表 DraftReady。只在 `Ok(DraftOutcome::Ready(draft))` 时读取 `draft.proposal` 的 `title`、`members[].name`、`members[].soul`、`rationale`。宿主分配 ID、只读权限、推荐槽位和群策略，复核成员、绑定代次、SecretRedactor 及人工确认。禁止持久化原始模型输出。
- `draft.source` 据实际绑定返回 `DraftSource::Https(api)`、`Codex`、`Agy` 或 `Fixture`。回环和模拟子进程不能算真实在线。`backend_id`、`request_id` 可关联预留，`requested_model` 只记录 Direct 请求模型，不能证明供应商实际路由。`usage: Option<hex_core::TokenCounts>` 来自同请求精确终值，缺失保持 None，ACP 上下文占用不计费。不得再次入账。
- `CancelComposerDraft` 按 draft ID 查同一令牌，在单写者写墓碑后调用 `control.cancel()`。预取消及在途取消返回 `Ok(DraftOutcome::Stopped(Stop::Cancelled))`，其他非成功终帧返回 `Stopped(stop)`。校验错误、异常退出或无法证明回收均不交付草稿。宿主只允许仍处于 Generating 的同代记录提交 DraftReady，取消与完成竞争以持久化 CAS 为准。不得执行迟到效果、自动降级或重放未决写。

## 双平面计量

每请求创建 `hex_telemetry::timing::Generation::new(dispatch_ms)`，向 `generation.effect(monotonic_now, effect)` 投递同一请求的已提交 core 效果，按 Phase::Begin / End 关闭阻塞区间，终止用 Phase::Stop。TTFT 用 `lane.ttft_ms(request)`，从派发到首个非空正文，独立于 usage。window_tok_s 是 3 秒活动窗口的绝对输出计数差分，包含供应商计入的推理。缺少两个时间点即未知。末帧才有 usage 时只可报告整请求或活动期平均值，不能用字符或 chunk 数充当 token。

RecordUsage 的 UsageDelta 交 UsageProjector::ingest，只记返回的有符号差额。OpenAI 缓存已含于 input，Anthropic 独立计入，用 TokenCounts::normalize，缺失桶保留 None。迟到对账不更新速度。QuotaSnapshot 单独交 QuotaBook，仅影响后续预留，不从 usage、HTTP 限流或本机历史推导权威账号余额。

## 验收与门控

默认测试只用合成数据、回环监听和独立父子进程。D25 两个单独的 ignored 用例完整名为 `live::tests::d25::llm` 和 `live::tests::d25::cli`，各自还要求对应 HEX_TEST_LIVE_LLM 或 HEX_TEST_LIVE_CLI 严格等于 1。仅在单独授权且离线门禁完成后精确选择，禁止全量运行 ignored。LLM 只读指定文件一次，固定协议、公开模型、官方主机、32 token 上限与禁工具问候。CLI 各用独立只读空目录与固定问候，不继承提供商配置。探针只输出经过 SecretRedactor 的白名单指标。实测机会一次性，结果由外盘脱敏摘要归档，不得凭此文档重跑。
