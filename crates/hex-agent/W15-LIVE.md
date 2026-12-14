# W15-LIVE-AGENT 接线与验收

基于 `9abb030976f44ef00a884c11b4abcb8c76e425b7`。沿用 [W1A 的宿主事务与动作账本](W1A.md)。两个 L1 在工作区内各自只依赖 hex-core。这里只交付库、离线验证与 D25 受限探针。生产路由、预算、凭据保管、订阅状态、权限、持久化与 UI 仍属宿主。

## W15-DAEMON-LIVE

在开启 I/O 和时间驱动的 Tokio 运行时上，每次请求持有独立的 lane、host、取消令牌和观察值。适合单写者的本地任务。同步回调必须有界，避免在回调中等待网络、外部进程或审批。

```rust
use hex_agent::{AgentDriver, Attribution, OpenSpec, Result, Stop, TurnRuntime};
use hex_agent::live::{LiveHost, Observation, TurnCancel};

async fn committed_start<H: LiveHost>(
    lane: &mut TurnRuntime, host: &mut H, driver: &dyn AgentDriver,
    spec: OpenSpec, attribution: Attribution, cancel: TurnCancel,
    observation: &mut Observation,
) -> Result<Stop> {
    lane.open_live(host, driver, spec, attribution, cancel)?
        .run(observation).await
}
```

1. 先提交 `lane.control(host, DecisionInput::Start)`。只消费已提交的 StartAttempt。用平台安全熵引导 PlatformHandlePair，按已预留的 run、账号、模型、端点、成员版本和胶囊签发 RunRef 及 HTTP 专用 SecretHandle。禁止把明文放入 OpenSpec、事件、环境或命令行。
2. `LiveHost: RuntimeHost` 复用 `AgentHostPort`。claim_start 原子消费启动权。send 只向本次 run 的有界队列写入 Outbound。bind 在检查签验对、当前栅栏、权限、预算、已固定安装或供应商与凭据绑定后，一次性返回 Transport。take 按 run 和完整 fence 重新检查并出队，无数据返回 None。切勿同时在 send 做网络提交。关闭后丢弃队列，取消只针对旧 run。
3. HTTP 用 `Transport::Http(HttpBinding::https(api, approved_endpoint, credential)?)`。完整 HTTPS 端点由宿主管理，禁止模型指定或从任意输入拼接。按协议注入敏感请求头，系统 TLS 校验，不跟随重定向，不使用代理、连接复用或客户端重试。HTTP 明文仅 `loopback` 数字回环地址与固定合成凭据。HTTP 头、URL、正文、工具参数、原始错误和子进程输出禁止日志、trace、附件或遥测。SecretRedactor 拒绝的摘要直接丢弃。回显防护按解析后的单个字段匹配，宿主仍须检查拼接后的数据和最终发布面。
4. Unix 原生驱动固定 `CliBackend(CliVersion::CodexExecV1)` 配 `Transport::Native(Installation::codex()?)`，或 `AcpBackend { initialize_id: 1, load_session: None }` 配 `Installation::agy()?`。仅支持用户本地固定安装，拒收自定义程序、argv、PID、环境。宿主先核验签名、版本、安装指纹及工作区，驱动在启动前复核规范路径和文件身份。不给原生后端 SecretHandle。CLI 只读沙箱、临时会话、忽略用户配置和规则。ACP 沙箱、关闭遥测，不宣告文件系统能力，拒绝权限请求，无自动认证、静默降级或自动恢复。对端仍有本机用户权限，沙箱参数和 cwd 不能证明完整隔离。需要强隔离时拒绝使用此入口。
5. `RuntimeHost::commit` 同一事务 CAS 完整栅栏，保存状态、事件序号与 outbox，再发布。实时路径复用 Session → LanePort → TurnRuntime → SwitchoverFsm。每个 chunk 到达即解析，保留 UTF-8、CRLF、跨包行、多行 data 的边界。每行和 SSE 数据上限 256 KiB，工具同时最多 64 个，增量参数合计最多 1 MiB。无协议终帧的 EOF 为 Interrupted，绝不能据此推断额度耗尽。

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

受限草案使用 `DirectLlmBackend { api: Api::OpenAiChat, model, max_tokens, tools: vec![] }` 接上面的 committed_start。沿用独立的授权、预算与归因。只用 DomainEffect::EmitVisibleText 追加预览。Payload::Delta 和 Snapshot 经运行时转成 TextDelta，禁止二次拼接。ThinkingDelta 单独显示，ToolArgumentsDelta 仅为进度。Intent 检查完整 JSON 对象、调用身份、允许名称、已收到的参数快照一致性及 schema 子集。支持 type、properties、required、additionalProperties 布尔值、items、enum、const、title、description，未知约束拒绝。宿主仍须校验完整业务 schema 并走 execute_once 一次许可。此 pump 不执行工具。只有成功终帧后通过受限草案验证才能交给人工确认。

## 双平面计量

每请求创建 `hex_telemetry::timing::Generation::new(dispatch_ms)`，向 `generation.effect(monotonic_now, effect)` 投递同一请求的已提交 core 效果，按 Phase::Begin / End 关闭阻塞区间，终止用 Phase::Stop。TTFT 用 `lane.ttft_ms(request)`，从派发到首个非空正文，独立于 usage。window_tok_s 是 3 秒活动窗口的绝对输出计数差分，包含供应商计入的推理。缺少两个时间点即未知。末帧才有 usage 时只可报告整请求或活动期平均值，不能用字符或 chunk 数充当 token。

RecordUsage 的 UsageDelta 交 UsageProjector::ingest，只记返回的有符号差额。OpenAI 缓存已含于 input，Anthropic 独立计入，用 TokenCounts::normalize，缺失桶保留 None。迟到对账不更新速度。QuotaSnapshot 单独交 QuotaBook，仅影响后续预留，不从 usage、HTTP 限流或本机历史推导权威账号余额。

## 验收与门控

默认测试只用合成数据、回环监听和独立父子进程。D25 两个单独的 ignored 用例完整名为 `live::tests::d25::llm` 和 `live::tests::d25::cli`，各自还要求对应 HEX_TEST_LIVE_LLM 或 HEX_TEST_LIVE_CLI 严格等于 1。仅在单独授权且离线门禁完成后精确选择，禁止全量运行 ignored。LLM 只读指定文件一次，固定协议、公开模型、官方主机、32 token 上限与禁工具问候。CLI 各用独立只读空目录与固定问候，不继承提供商配置。探针只输出经过 SecretRedactor 的白名单指标。实测机会一次性，结果由外盘脱敏摘要归档，不得凭此文档重跑。
