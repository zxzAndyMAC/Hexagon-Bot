# W1A 离线接线与验收

基线为 `zero-base/v2` 的 `5b2ada02907931683a6c543953a0c22d8d03bb48`。此处的驱动和计量器均由宿主调用。两包内部依赖仅有 `hex-core`，没有进程、凭据存储、账本写入、网络客户端或跨包测试代码。测试使用匿名合成数据，未登录或探测任何本机引擎。

## 接线顺序

1. daemon 在单写事务中冻结 lane 和槽位，核验成员、就绪状态、权限、预算和未决动作。将宿主授权的运行引用、可选 SecretHandle、截止时间及已脱敏投影装入 OpenSpec。按已核验的引擎和协议版本选驱动，未知版本失败。CLI 的 V1 指本文夹具覆盖的事件格式，平台需自行绑定安装指纹与可执行版本。
2. 实现 AgentHostPort 与 ResourcePort。claim_start 在预留记录上原子消费启动权，按 lane + slot 唯一约束 attempt，失败启动也计入。传输重试须同 attempt 换 request，最多两次，是否允许由 core 与宿主决定。current 和 send 在实际提交时重验 fence、成员版本、停止墓碑与 run 绑定。workspace 仅解析平台已授权的目录。read 校验资源白名单、版本、解析后边界和字节预算。凭据仅由平台按目标注入。
3. AgentBackend::open 返回每次请求独占的 Session。宿主在有界队列串行调用 headers、feed、tick、cancel、eof，独立控制通道优先投递取消与截止时间。ACP 只写换行 JSON-RPC，initialize 响应的数字 ID 匹配前保持管道打开，超时走 Cancel。未验证就绪时只做握手。当前未声明 ACP 文件能力，权限请求明确返回 cancelled。CLI/ACP 的自执行操作仅观察，Opaque 禁自动写续接。退出、取消和清理结果由平台另行登记。PTY 仅识别 EOF 为 Unverified。
4. emit 按请求和 seq 归并。Delta 追加，Snapshot 按项替换，Intent 尚未取得许可。宿主核验本次工具 schema 后映射到稳定的业务 ActionRef，调用 execute_once。decide、execute 共同完成一次性授权绑定、持久化 Dispatching 与消费。lookup 比对作用域、目标和参数，reconcile 只能使用注册的只读核验。失联、未知写入或旧身份不得重派。旧帧只核对已有动作或同请求费用。Terminal 经宿主 CAS 封口，tick 需要由平台定时驱动。
5. BotComposeWithAi 和 MemoryDistiller 通过 RestrictedInference 接入已就绪、禁工具的受限推理，后台调度、价格与权限复核、全局去密、审批、记忆水位及撤销由宿主承担。只允许传入已按字段和可见范围筛选的数据。包内标记过滤无法识别任意秘密。不要记录 Payload、请求体、模型原文或原始终端流。

## W1A-CORE 替换点

|当前边界|合入后对应值与责任|
|---|---|
|TurnDispatch、OpenSpec、Event|沿用 core 的 SessionId、BotId、TurnId、AttemptEpoch 和 SecretHandle。将 lane、epoch 映射到 FencingToken。slot、attempt、request 和 membership_revision 的临时整数引用换为宿主签发的强类型 ID 与修订号。|
|Fault、Gate、Stop、Mode、Cleanup|向 core 的失败、完成、排空输入投递证据。Gate 只给限制条件。D09 的手动轮内切换、候选排序、同池跳过、取消优先、退避与重启由 core reducer 和 daemon 事务执行。|
|HandoffCapsule、Receipt|从 core 已验证的胶囊取目标、约束、回复位、水位和完成回执。未决动作阻断投影。读取宿主 EffectReceipt，并在同源水位一致时才传 load_session。补齐、重建、群顺序与去重均由宿主决定。|
|usage::UsageRecord、Sample、Counts|按 core UsageDelta 的主机、身份、会话、Bot、轮、attempt、request、计数域和样本序号归并。按独立域喂入输入、输出等数值。Final 置换贡献，按有符号差额入账。SessionCounter 由宿主按会话与代际隔离。|
|quota::BillingScope、QuotaSnapshot、Window|与 core BillingScope、QuotaSnapshot、RateLimitWindow 逐窗映射。limitId、组织和计划归属由宿主解析。只把同身份、新鲜、明确强制停止的证据用于下一请求。估算或仅有百分比不能硬切。|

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
|F01–11|11|36|Fake 驱动、胶囊与独立内存宿主的切换、故障及群事件|
|W01–06|6|12|动作门禁、迟到回执和模拟宿主账本|
|M01–05|5|13|草案、去噪提炼与模拟修订、工作区和删除索引|
|T01–15|15|36|遥测计量、计时、归属、额度。事务预留和调度反应由独立测试宿主模拟|
|合计|54|135|hex-agent 39 条，hex-telemetry 15 条|

另有 13 项适配器回放与故障测试、12 项账本与遥测测试，共 79 项。测试宿主没有验证未合入的 core、daemon 持久事务、实际进程回收、真实模型质量或计费。样本库由合成的 SQLite 表和生成记录构成。committed.wal 随 opencode.db 使用，测试仅在临时目录把它命名为数据库的 WAL。

依赖中 serde 与 serde_json 用于受限结构和 JSON 协议，sha2 用于路径及记录的单向标识，sootmark-sqlite 仅作无存储能力的纯 Rust 文件格式解码，zstd 处理压缩帧，tempfile 仅用于隔离测试。根清单未改。锁文件新增 sootmark-sqlite、zstd、zstd-safe、zstd-sys、jobserver。构建门禁按工作区要求运行，测试命令为 `cargo test -p hex-agent -p hex-telemetry -- --test-threads=6`。
