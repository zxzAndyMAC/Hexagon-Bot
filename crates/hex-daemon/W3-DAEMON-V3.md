# W3-DAEMON-V3 验收记录

最终验收仅计 `129a2646`。本包格式、工作区 check、工作区严格 Clippy、依赖图通过。全包 430/430，0 失败、0 忽略，含原有 339 项及新增 91 项，用时 177.29 s。非增量 daemon 同版连续五轮各 24/24。另做的全工作区格式检查未通过，28 个文件均在范围外。

## 范围与可复核版本

- 仅本地 `w3/daemon-v3`。起点 `34b5dd8233a246ccec6015c95da1beb283a0e091`，本包阶段提交 `77c38cd2`、`1244ab44`。经 PM 单独授权，在 `b4fc40d7` 继承唯一整合版 `ab8342386042987157a49ca143457346574ba3c5`。已核对起点及 Agent `4d14755b`、协议 `ef2e23df` 均为其祖先。合并保留双方历史。相对整合版，三点比较和净差均只在本包，清单和锁零改动。
- 首次冻结 `3dce7d093dd633644aa2ef6b7e10bb72993007c8`，52 个文件，+10320 / −281。W3 定向 `cargo test -p hex-daemon --locked --test wire w3_ -- --test-threads=6` 通过 59，失败 0，忽略 0，过滤 181，用时 6.93 s。服务与选择 15，运行时 11，Bot 17，会话与文件 16。全包结果单列，未将定向结果重复累加。
- 以下路径相对 `crates/hex-daemon`。约束来自根目录 AGENTS.md、.progress/decisions.md D08、.progress/contracts、D28/D29、#233 和实际强类型定义。两份调研只用于理解用户场景。未把调研草案当作协议。未推送，未修改共享分支、桌面、协议、UI、系统软件或用户仓库。
- 修订冻结 `cd04d65dfd152aa8e1623b0a631fbc2c77fcbd3a`。相对上一版 28 个文件，+2717 / −300，整合版三点比较 56 个文件，+12790 / −334。修订版包内全目标 Clippy 通过。串行认证烟测 1/1、本地首请求 1/1、`cargo test -p hex-daemon --locked --test wire -- w3_ bindings:: logical_workspace_history --test-threads=6` 为 92/92，0 忽略、169 过滤，11.61 s。内含 W3 服务 26、运行时 16、Bot 17、会话文件 21，另有旧工作区等 12 个。上一次联合首跑 85/91，六个最先启动的子进程套接字未在原限时出现，同一二进制重跑 91/91。冷启动原因未能唯一确定。未把重跑、嵌套子进程和定向测试重复算入全量。
- 第三次源码和测试冻结 `314ab47588a76231c21a952c535bd23879eeed48`。相对 cd04d65d 再修订 15 个文件，+598 / −112。`ab834238...314ab475` 共 59 文件，+13277 / −335。逐项核对净差、三点差、祖先和清单锁。包内全目标严格 Clippy 通过，原六线程定向 `--lib --test wire -- w3_ bindings:: logical_workspace_history qa_picker_labels --test-threads=6` 得到 lib 1/1、wire 96/96，忽略 0，过滤 20 和 168，用例用时 0.17 s 和 11.11 s。新增 83 项 wire、4 项 lib。全包测试的 8 项原编译失败文档检查单计，嵌套进程的局部结果不重复统计。

- 最终源码与测试冻结 `129a264650d1ea155f3ac763f230236b30cf2bb8`，比 314ab475 增量 7 文件，+544 / −40。整合版到此三点差 60 文件，+13781 / −335。前一提交 `77bf6a69b1ed1e9dfd1255bae07b2eadd4212724` 严格包内 Clippy、独立鉴权烟测通过，定向同命令 lib 4/4、wire 97/97，0 忽略，过滤 20 和 168，用时 1.08 s 和 12.97 s。冻结后首项包内 fmt 检出新增测试 interrupted.rs 第 1 行空白，0.94 s 退出 1，后续门禁停下。再执行格式化只删除这个空白行，`git diff --ignore-blank-lines --exit-code 77bf6a69 129a2646` 通过，最终版重新从头运行全部门禁。报告单独提交。

## 真实可达性与覆盖

| 组 | 普通进程和共享入口 | 额外宿主条件、失败边界及测试 |
|---|---|---|
| ① 服务 | `serve_with_release → Providers::stored` 从本地记录恢复，空配置和已配置启动都不试连或预读钥匙。本地无钥服务保存后同进程可用，重启仍可按原路径对话。59 个预设，`provider_url::preview`，独立同步线程跑 `CatalogBinding` 检测与发现。模型分页、启停、后台路由和引用约束进入单写事务。 | `tests/wire/w3_services.rs` 使用真实鉴权 UDS、普通子进程和回环 GET、POST、SSE 验证，检查模型、路径和无鉴权头。33 个模型跨页，后台路由重启保留。禁用活跃路由、删引用、跨目标更新、旧修订及 SQL 故障均拒绝。未支持的 Jev 专用模板标注不可用，冻结枚举缺 Jev，必填协议字段不能表示空支持集，准备时严格拒绝。GeminiNative 和付费最小生成未开放。 |
| ② 选择 | `turns/selection.rs` 按会话、Bot、链修订校验，已保存、下轮、活跃分离。切换复用活动 FSM、清理、导入水位和 `build_sanitized_cross_engine`，保留未知写屏障。模型选择和服务变更均为快照。 | 真实回环验证下一轮消费一次，档位证据须匹配服务修订、API、模型，目录提示和思考文本均不构成证据。宿主 `with_service_effort` 经 EffortPolicy 和 HttpBinding::with_effort 出站并核对 Observation。受信 `serve_native_with_selection` 经 Installation::with_selection 消费 selection_args，临时 Codex 子进程验证实收参数，绑定版本、产品、原始程序 SHA-256、模型和档位。无证据不加参数。ServiceView 冻结字段含 brand_key，图标和模型描述从 AgentBackendStatus、服务模型页及选项读取。 |
| ③ 配额 | 普通进程 `GetQuotaWindows` 无样本返回空窗及零观测时间，估算用量、模拟限流和真实 HTTP 429 均不补窗。旧单值只显示 legacy，无伪造时长或重置。 | `telemetry_store/subscription.rs` 保留旧表，HXTL 惰性建表。受信观察入口经 QuotaBook、BurnRateForecaster，分别记录 scope、pool、metric、window、source、信任等级和时间。UDS 验证独立过期、预测、订阅刷新及 Estimated 不能覆盖权威或触发 HardStop。固定种子 0x0023303b。自动采样待 W3-LIVE-QUOTA-COLLECTOR。 |
| ④ 防休眠 | 三态偏好和到期，真实 TurnId 租约覆盖 Lane、原生 RunRef，定时 tick、最后一个释放、退出清理。 | crate 根禁止 unsafe，`platform/w3_power.rs` 采用受管系统 caffeinate -i -w，仅防系统空闲睡眠。独立测试核对进程断言及完成、取消、失败、强杀后的释放。 |
| ⑤ 升级 | 规范路径区分六类渠道，无可信发行源只读提示且不可准备可执行计划。没有发起包管理器或系统更新。 | `HostServices::with_update` 只接受受信启动端预核签的发行资料，daemon 核对身份、版本、协议和摘要。临时安装验证四条 UDS 分别准备、订阅、签发和确认，进度按登记计划、应用、epoch、TTL、backend、内外 seq 复验，阶段与 wire_log 同事务。复探失败回滚原 inode。未承诺断电跨进程自动恢复。外部发行源待 W3-CLI-RELEASE-FEED。 |
| ⑥ Bot | 项目书签与工作区权限分离。删除项目保留获准的 Bot 默认值，实际撤权同事务清该域。更新缺省或 null 保留默认，Some 复核绑定，覆盖空集清除。连接器准备、完成和断开经宿主凭据。巡查手动本地只读，派发为通知。 | `w3_bots`、skills、multiplexer、worktrees、recovery 复用能力判定和真实登记。匹配 MCP Schema 后只缓存统计量，缺缓存为 0。活动 Turn 的 ask_user 产生问答，Hook、D21、巡查与问答聚合。覆盖权限漂移、两类恢复、备注失配、重复提交及换钥失败。未做外部 OAuth。 |
| ⑦ 回合 | 审计划、上下文压缩、用量、差异与撤回走 `w3_work` 及原会话日志。字符估算，摘要保留首尾，历史回放不被截断。 | 仅注册 `HostServices::with_turn_edit` 并单次批准才执行受审编辑，复用 effects 动作槽，绑定 session、turn、attempt、代次、目录、路径、前后摘要和前像。写后验证才记账，整批回滚先复核全部现值，漂移 Conflict，不使用 git reset。普通 IDE 保存不入账。无外部 ApplyTurnEdit，未声称多文件崩溃原子性。 |
| ⑧ 引用与文件 | target_session_id、target_seq 指向本会话真实消息，验证作者和脱敏摘录 ≤240 字符，回显并持久化。三条文件入口核对 session、scope、原生选取、代次和目录。 | 逐段 O_NOFOLLOW，限 48 KiB 文本。None 仅原子新建，Some 校验摘要、文件身份与锁再替换。覆盖旧字段、群聊、跨域、链接、超限、双写和重新授权。外部编辑器若绕开协作锁，不承诺跨进程绝对互斥。 |
| ⑨ 日志 | `auth/workspace.rs` 与 `transport/logs/files.rs` 复用安全叶名，绑定不足时使用通用名称。 | 验证分区可区分，不在名称暴露哈希或父路径，沿用撤权访问限制。 |

## 宿主与迁移边界

- 凭据控制帧与公开 ClientFrame 分离，已认证本地应用和 daemon epoch 限定所有权，支持跨连接池。草稿 ≤300 秒，审批 ≤30 秒，单调期限、一次消费、失配销毁。重启无内存授权。公开页面 ID、request_id 及公开挑战均不能单独批准。
- `AuthGate` 在清零应用密钥前提取 ring HKDF_SHA256 PRK，固定 salt 为 hex-deposit-aead-v1。每回执用 key 域、epoch 大端、UUID 原始字节、绑定摘要派生 ChaCha20-Poly1305 密钥，AAD 用 hex-deposit-v1 域及同组上下文。独立帧为大端长度、非零 12 B nonce、密文、16 B tag，载荷 29–4124 B。合法 UTF-8 无控制字符，密文缓冲零化。固定种子 0x230031ad 及错摘要、旧 epoch、越界、重放均验证不写 Vault。桌面方独立合成整帧 41 B SHA-256 为 `1ad92b847cdd55e6631884ef6a6bc4f1603d9dd6ced5862987f2ab17f69c6eb1`，仅作跨端编码对照。
- 生产 Vault 采用 Data Protection、禁同步，服务 dev.hexagon.daemon，独立 UUIDv7 account。主库仅存不透明引用，视图仅含脱敏指纹。测试走合成 SecretStore，不碰个人钥匙串。换端点重新登记，确认未提交才清新钥并保留旧授权。关闭时清临时登记，清除异常留待进程内重试。
- 审批摘要取强类型紧凑 JSON。更新核计划外层资源、决议和全计划内层，落盘前再验安装与目标。NeedsYou 核权威条目和 (decision, note)，Hook 重验完整计划与文件，恢复重验完整检查点及 fence，恢复候选由 daemon 预分配，Abandon 不发新命令。ResolveNeedsYou 与批准原操作互相独立。旧直接命令仍需现有宿主复核。
- HXDB v2 保留 0600、单写 Actor、BEGIN IMMEDIATE、首次迁移前主库和 WAL、SHM 快照。needs_schema 和 wire::prepare 覆盖 services、service_models、route_bindings、background_utility_route、w3_context、w3_plans、w3_edits。沿用 wire_records 保存偏好、项目和问答。测试 `work_state_upgrade_protects_an_existing_v2_database` 演练旧表补建与坏表回滚，服务测试用触发器制造提交故障。新提供方快照在提交后替换并通知，流式升级日志与业务状态一起提交。

## 失败证据与修订顺序

1. 先挂认证 UDS 测试。冷启动首批出现 NotFound，原时限原二进制复跑 0/9，七处 Unsupported，另两处分别是引用误接受及日志分区名不符。未增加 5 秒 UDS 启动时限、4 秒读超时或其他原测试时限。
2. 空配置预设先通，后续每轮暴露新的断点。合法 URL 曾误报 SecretRedactionBlocked，改为 URL 规范化、路径校验和 SecretRedactor。热注册无路由、选项 Unsupported、实时切换 Conflict 分别由动态提供方、选择校验、活动执行器邮箱接入解决。
3. 合入前 48 项中 45 通过，2 次 expected local HTTP、1 次 ValidationFailed。保留这三个红灯直到 PM 核准上游入口，就绪后分别验证普通进程对话、请求档位及实际子进程 argv。原生夹具最初以 /tmp 别名启动，改用规范化临时 HOME，保留固定路径保护。一次直接运行未从 crate 目录进入，导致测试夹具找不到，已按 Cargo 的工作目录复跑。
4. 新基线曾拒绝编辑草稿，补上 target_service_id 和修订双重核验。服务更新用受控 SQLite 触发器使写入中止，核对旧视图与 Vault 数量。已登记连接器的失败路径同样验证新引用清理。缺发行源时 reason 原为空，补只读指引。切换期间出现的并行模块缺失、临时签名与测试过滤参数错误均单独记录。
5. 流式请求持有期间禁用服务曾返回 ServiceSaved，现按活跃回合及生成中的后台请求拒绝。已发 high 的活跃字段曾为 None，现收到有效流响应再投影，下轮仍默认。跨页 33 个模型保存曾报 ValidationFailed，去除误用的总数限制。修复后三项均通过。目录本身可分页，未分页的后端列表仍受冻结 64 KiB 单帧限制。
6. 协作测试的独立红灯还包括双窗数值 7500 与 2000 不符、MCP 预算 0 与 31 不符、空审批误放行、D21 私有字段漂移未拒、删书签误清默认、计划缺失与断续差异行数不符。各组保留原断言，修订后运行时单独 27 项、Bot 24 项、会话文件 31 项通过。这些集合有交集。旧 bindings 单测及原生启动出现过一次性超时，按原时限复跑。

## 三轴复审后的同轮修订

- 服务提交前先取发现缓存发布锁，再进入单写事务。发布锁中毒测试原来已执行提交，现在返回错误时未提交。路由快照先构造，取得路由写锁后提交并替换。成功后失效缓存和通知。真实 UDS 轮换及断开曾错误回 Unauthorized，SQL 回滚也曾被清理错误覆盖。现在旧引用删除失败只产出固定脱敏诊断，保留已提交的回执、事件、修订和新钥。失败路径再查主库服务和连接器，确认新引用未使用才删除。删除后重启再退役也取得本次宿主身份。每次 tick 至多重试八个积压引用，积压达到 128 时停止接受新登记。进程退出仍有清理失败会报错，未将队列持久化，强杀或持续不可用时存在残留孤立引用风险。
- 测试入口在所有校验前计数。受损帧、非法 UTF-8、错绑定和固定种子变异全部为零次 put，合法的独立挑战仍能使用。交叉提交之前错误剩余 2 个引用，修后只有未涉入的第 3 个挑战仍有效。仅四张服务表缺失的 v2 库只做一次快照并通过连续两次重启，故意构造的错误表触发 RolledBack，主文件和迁移前逐字节相等。
- 目录绑定原先在回环模式读取一次合成 Vault。现在进入绑定之前验证策略，读取为零。缺远端推理证据时，引用或目录可达都不足以确认认证。公开状态 Unknown，禁止选择和实际出站，目录响应不能改变此结论。MinimalGeneration 和 GeminiNative 明确 Unsupported，后续受限验证由 W3-REMOTE-MINIMAL-VERIFY 承接。后台路由重复 command_id 之前会再次更改修订，现在事务拒绝重复。品牌映射共用。换端点、协议或引用会分配新隔离池，不沿用旧计费窗口，不能据此推断账户或计费限额。
- #233 逐次授权。普通进程中，目录和本地配置单独不足以点亮后端。首次推理状态先红为 NotRequired，修订后 Unknown。每次明确的用户回合或已授权后台任务进入 open_live 前再次复核运行槽、授权代次、活动围栏、冷却、主库的当前服务、模型、无钥属性与完整回环地址。仅该次 OpenSpec 获得临时就绪许可，LiveHost::bind 和派发再验预留指纹。只在该服务修订、端点、协议、模型收到有效完成终帧后，在内存中显示 NotRequired。失败、停用、换修订或重启即清除。本地实测第一条连接直接 POST，未增加空连接或预探测，流未结束、401、改版和重启的列表与快照均为 Unknown。无远程授权探针或额外付费请求。
- 禁用目标前已有 Choice 导致过时快照和后续请求失败。现在同事务撤销相关选择和快照，真实新消息运行剩余授权槽，无自动重投。双窗原无时标相同输入误续期，现要求受信采集时间，旧样本幂等。原生自退曾遗留 2 个租约，主循环回收已退出进程。升级曾误报 Failed 且重启丢失中断状态，现先持久化移动意图，未知时保留进行中阶段并返回 UnknownSideEffectInFlight，重启核实身份，拒绝覆盖漂移安装。不能证明恢复的情况保留备份并提示人工处理。
- 合法 D21 签发后提交非空 new_command_id 原报 Unauthorized。现消耗回执、验证归属和资源后校验参数，返回 ValidationFailed，原值也不能重放。ConfirmResume 和 Abandon 均覆盖空备注和非空备注，Hook 异类拒绝不变。单独原样回归 21/21。
- 持久化受审写入及撤销意图后才改盘，第二次提交登记结果。故障后重新原生选取才能通过 GetTurnDiff 对账，未确认结果不重复执行。锁住批次第二个文件的回归最初发现第一个 inode 已改变。修后按相对路径顺序取得全批锁，全部核验才发布，替换后保留新 inode 的锁供补偿使用。统一的正常写和撤销路径在同目录暂存并 fsync，读回锁定文件，核对摘要、目录项、设备、inode、ctime、mtime。None 使用 linkat 原子新建。认证 UDS 中的文件层受控屏障单独模拟同 inode 等长编辑、权限变化、mtime 变化和换 inode。另有双客户端对同摘要写和并发新建，各只允许一方成功。非协作写者在最后检查到 renameat 之间仍有内核竞争窗口，未承诺操作系统按摘要原子替换。
- D20 禁止危险旧标签外泄。旧测试原要求把客户端注入的相对路径照原样返回，与目标冲突。经 PM 单独核准，仅 tests/wire/bindings.rs 的 v1_upgrade_and_rollback_do_not_turn_history_into_authority 在注入后复制期望对象，将 display_name 设为 Workspace。仍逐字段比较完整 DTO 和全部越权拒绝结果，增加全帧无旧危险串及同域新会话合法 work 叶名对照。原回归曾 34/35，增量历史仍泄露旧值的红测另行复现，现对 WorkspaceChanged 的前后名称同样投影。

### 原时限及冷启动

首版全包停在 tests/platform.rs 的 explicit_guide_requires_matching_purpose_and_private_tty。单跑同二进制通过，六线程复现 6/7，另两次压力复现 2/7。五个独立新 inode 的合成 Mach-O 同时启动，在单独观察中首字节用时 0.418、0.894、1.340、1.902、2.461 s，另一组最慢 2.332 s。spawn 仅 2–50 ms。观测能说明原 2 s 预算会被超过，不能据此推断系统根因。修订版未经夹具调整也复现 6/7。

经协调方授权，tests/platform.rs 的五个独立场景在发放许可及计时前限制为两个冷启动夹具并行。各自独立目录和新可执行文件，仍未预热夹具或重签。用例内进程组隔离的双进程、脱离子孙、独立 PTY、密钥管道及 ACP 各原有调用保持不变。六线程、25 ms 超时、2 s 首包及其他原时限不变。一次仍与其他链接重叠的运行 4/7，独立同版 7/7。该调整未消除高负载下并发冷启动时限风险。

## 第二轮复审与定向复验

- 旧版本在同服务目录从 A 增加到 A、B 后，B 的配额窗口实得 1、期望 0。现将单模型初建的旧池只绑定该模型，每个新增候选有独立标识。目录缩减再增加时不复用已删除映射。只有宿主 `with_service_pool` 传入精确服务 ID、修订、模型和受信池才能显式共享。新标识只用于隔离，无样本仍为未知。状态、额度、发起和执行前复核共用该路由。真实 GET 扩展、缩减再增、重启后 A 保留权威硬停，B 不受影响并能发送回环 POST。受信宿主下过期版本无效，当前版本的授权共享池才拦截 B。模型相同但目录换修订后，旧档位快照曾继续显示。现在证据失效时清理相关 Choice 与快照，再发送无未经确认的推理档位。
- 服务回执误交到连接器时原本合成 Vault 仍有 3 项，期望 2。现在查不到连接器计划时也按同一 application 和 epoch 核销实际提交的登记。反向误交不能消耗目标服务草稿的独立挑战。覆盖已知和未知目标、两方向、独立对照、正常完成及原回执不可重用。未更改同类错误草稿的处理。
- SQLite 触发器在意图落盘后使批次计数不符，恢复意图并重启，用另一会话按原摘要保存与 Agent 目标相同的文本。原实现错误显示可撤销。现把预先锁定和同步的暂存文件身份随意图存入 `wire_records/EditPublication`，按动作绑定设备、inode、mtime 及可用的创建时间。重启后再核权威序列、摘要与源或目标文件身份。写和撤销的中断均不再凭相同内容确认，发布后 SQL 中断仍可恢复。旧记录缺证时拒绝回滚。换会话目录或撤权后清除失去关联的记录。强杀可能留下未发布的隐藏暂存文件，不能据其重放。
- 子目录原先在持锁后被替换时未返回 Conflict。扩展原文件层受控屏障，替换已通过初检的内部目录，复核新旧目录内容均不被覆盖。只有进入暂存后观察到的变化按冲突处理，原有拒绝越界和初始鉴权逻辑不变。首次定向重新链接曾有 6 项套接字 NotFound，同二进制原参数复跑稳定出现上述四项业务失败及一项文件层失败。修复后定向 8/8 及文件层 1/1。
- PM 单独核准第二处原断言更新。原 `tests/wire/qa/workspace.rs::qa_picker_labels` 在无安全叶名时检查回退值字节长为 12，实际 Workspace 长 9。原逻辑用标识哈希前缀，不符合 D20。现逐个断言 Workspace、Workspace 2、Workspace 3、Workspace 4，互不相同且无摘要和父路径，原安全叶名、完整 DTO、重启和权限检查保留。没有改生产展示去满足旧长度。

### 清理与状态断言的证据范围

- 服务轮换和删除、连接器断开的故障均在合成宿主中触发。测试在进程内恢复 Vault 后等待清理，再核对数量。轮换的重启验证发生在本进程已完成重试之后。持久化的是当前有效引用和业务修订，`pending_erase` 仅为进程内队列。未验证持续故障跨重启自动回收，代码也未提供此保证。无法确认事务结果时保留引用并给出固定诊断，避免误删。
- `tests/wire/w3_services/review.rs` 中 `observed_state` 直接核对本地 ListBackends 的 auth 与 ui_status.primary 是否 Ready，BackendStatus 首批快照按 backend_id 找到对应项，仅直接断言 orthogonal.auth，未直接断言该本地订阅项的 ui_status.primary。另一个缺失远端凭证验证的回归同时直接断言列表及订阅的 auth 为 Unknown、ui_status.primary 为 Unauthenticated。

### CfT 负载对照

- cd04d65d 原六线程全包的 wire 257/261。qa_autonomous_navigation 首 Open 和 qa_browser_lost_navigation_receipt 报 BrowserUnavailable，qa_browser_open 报 UnknownSideEffectInFlight。后两项日志无法定位更细的内部阶段。另一项是前述 qa_picker_labels。实际套件中也有真实浏览器生命周期和导航通过。同一测试程序原三项 3/3 用时 15.86 s，逐项 8.44、6.24、15.43 s。原六线程仅跑浏览器组 5/6，r2_navigation 初次 Open 在 14.660 s 返回 BrowserUnavailable。分别与 qa_browser_open 和 qa_autonomous_navigation 配对均为 2/2，Ready 在 8.836 s 和 5.908 s。此时长包含其他阶段，不能单独归因引擎。
- 另以同版程序独立启动五个测试进程，每例使用独立临时树、受管进程和配置目录，三例 clone 原包，两例链接相同已核准的只读包。r2_navigation 约 1.292 s 开始 Open，6.218 s 观察到 Chrome，16.294 s 收错，16.463 s 观察到退出。26.268 s 最后采样已无跟踪到的后代。时间点为采样近似。整合版到 cd04d65d 的 hex-browser、daemon browser.rs 和浏览器原测试零差异。新增循环维护非浏览器租约和回执，独立实例间无共享队列。
- 独立控制变量实验直接用同一 D08 产物 `libhex_browser-649f4d27f4429a5a.rlib`，外盘临时 Rust 夹具仅调用 BrowserDriver 公开接口，无 daemon。五进程 verify 用时 4.619、4.658、4.591、6.568、6.568 s。open 用时 7.870、10.000101291（Timeout）、6.718、7.536、7.536 s。双进程 verify 3.635、3.639 s，open 3.036、6.035 s。成功打开均核对 ready、viewport、close。七个 wait_for_cleanup 都成功，七个隔离 profile 根剩余项均为 0。说明同负载可在引擎直接复现超时，无法据此断言首败均为同一具体原因。
- 依 PM 条件核准，只对上述五个独立浏览器冷启动测试在构建夹具和原计时前限制同时进入两例。保留六线程、每例独立冷启、用例内并发、取消、超时和断言。不表明生产五路并发通过。
- 调整后首次浏览器组 5/6。qa_browser_open 在发送 Open 前的 desktop auth 为 3.21078225 s，触发原 3 s 断言。此处与引擎超时是不同阶段。原二进制独立对照鉴权耗时 143.61 ms，该项 14.61 s 完成。其余五项均通过，r2_navigation 5.949 s 就绪。未放宽启动时限。

## 隔离环境与证据范围

- D08 使用工作区忽略配置并锁定 jobs=5，RUST_TEST_THREADS=6，所有 Cargo 编译、检查和测试用 nice -n 15 及锁定依赖，CARGO_NET_OFFLINE=true。专属 target 为 `/Volumes/HexagonBuildCache/targets/w3-daemon-v3`，TMPDIR 为 `/Volumes/HexagonBuildCache/tmp`，独立临时 HOME。rustc-wrapper 为 `/Users/andyzheng/.local/bin/sccache`。force=true 指向外盘 sccache、tmp/hex-sccache.sock 和 30G 上限。未删除共享缓存或改个人配置。
- 唯一获准的外部下载为官方固定 Chrome for Testing 159.0.8154.59 mac-arm64 临时归档。ZIP、文件树与主程序 SHA-256 分别为 `f5ee4cd641f1c3b0b15ec3f5126881fc08a9bf61a35c84b869379c842b6da0b4`、`a5c305c39cd5e15970a77530db09d7ed3ac3acf799f601741a682f12115de8da` 和 `5cece4d8ec2b7cbd8234951dfb3cc15010a31b51e24dd2710db11e22d4e9e315`，均匹配 #209 核准值。整包 codesign --verify --deep --strict 返回 1，原始诊断 `code has no resources but signature indicates they must be present`。独立同字节主程序严格验证返回 0。未重签、未改系统保护或引擎检查，未将整包严格验证记作通过。通过 HEX_WAVE_BROWSER 指向原包，仅跑既有受控回环测试。
- 未使用真实用户密钥、外部模型服务、OAuth、真实升级、个人仓库或外部安装。测试构建了合成的进程、回环目录、对话和独立临时工作区，使用原生受控宿主和测试用 SecretStore。没有执行桌面 UI 联调，未测真实 Keychain 联动。

## 会话隔离和多文件补偿

- 314ab475 复审后先做认证 UDS 回归。两个会话都选择同一个非首选后端，A 指定 high，B 采用模型默认档。刷新后 B 的完整选择实际为 None。原来的整体撤销适用于后端消失，档位失效时改为按 session 与 bot 的 Choice 主键删除，并同步精确快照。热刷新和重启两种情况下都验证 A 清空、B 原值保留及订阅首帧，B 下一次实际 POST 到第二个回环端点，A 到第一个，均无未经确认的档位。
- 文件夹具最初用演示回合，因没有已封存的真实推理记录被 Unauthorized 拒绝。改为认证 UDS 和独立回环推理得到真实计划，由宿主逐次审批。屏障仅在单元测试构建中生效。向前写和撤销分别跑红。第二个文件在首次发布前已漂移，首个文件内容虽恢复但 inode 发生变化。第二个文件在首个发布后才漂移，重启查询实际为 Conflict。
- 现先全量复验所有锁定目标，每次替换前仍逐个复验。若需补偿，反序替换并复验锁定身份，先提交已核实的补偿状态再回原冲突。撤销失败后只登记本次补偿产生的身份或原锁定身份，绝不采纳外部改写的新身份。正向写未完成时不记已提交效果。测试核对重启后查询、效果数、首文件身份和拒绝重试。两份都被人工改变时，补偿拒绝，返回 UnknownSideEffectInFlight，保留未决状态，重启查询 Conflict、重试仍未知，手改均保留。未承诺跨文件系统调用的原子性。
- 未发布意图后另一会话 IDE 保存相同内容的用例改为精确核对 Conflict、UnknownSideEffectInFlight、未决状态和 Committed 数。正向写为 0，撤销仅保留初次写的 1。第一次重链后两个 wire 用例 5.01 s 时均报 NotFound，同一二进制原参数对照 lib 2/2 和 wire 2/2，后续加上补偿无法确认的对照再联合跑。

## 最终版独立复验

协调方汇总的 129a2646 复验结论如下。

- Standards 无阻塞，保留一项非阻塞建议。后续可将 `w3_work/ledger.rs` 第 432、464、499–503 行的两个布尔记账参数改为显式结果枚举。本次未改。
- Spec 无阻塞、无建议。会话间选择隔离、正向写和撤销的整批补偿、IDE 同内容手工保存的效果计数均已关闭。
- 后端针对增量 7 文件的静态核查通过。未单独覆盖最后一个文件发布后至记账前的再次漂移、补偿中途进程崩溃，或两个显式档位中仅一个失证。实测组合是一个显式 high 加一个模型默认档。协作文件锁保护范围和非协作进程在最终复验与 renameat 之间的竞争窗口仍然存在。
- 三项独立后续工作为 W3-REMOTE-MINIMAL-VERIFY（原生授权、远端真实推理验证和证据生命周期）、W3-LIVE-QUOTA-COLLECTOR（受权双窗采样）、W3-CLI-RELEASE-FEED（可信签名发行源）。本轮未将受信宿主夹具的结果计为普通启动已有相应外部来源。

## 锁定门禁与时长

每格列出退出码和墙钟秒数。四个版本各自固定，测试线程数 6。五次非增量测试只运行 daemon 集成目标，每轮 24 项。独立 smoke 运行同目标的 real_daemon_requires_application_proof_and_reclaims_socket，保留原断言和时限。

| 顺序执行 | 3dce7d09 | cd04d65d | 314ab475 | 129a2646 |
|---|---|---|---|---|
| cargo fmt -p hex-daemon -- --check | 0 / 0.78 | 0 / 0.85 | 0 / 1.33 | 0 / 2.16 |
| 额外 cargo fmt --all -- --check | 1 / 0.87 | 1 / 0.89 | 1 / 0.87 | 1 / 1.81 |
| cargo check --workspace --all-targets --locked | 0 / 69.08 | 0 / 8.57 | 0 / 10.67 | 0 / 5.74 |
| cargo clippy --workspace --all-targets --locked -- -D warnings | 0 / 19.08 | 0 / 10.83 | 0 / 11.60 | 0 / 10.87 |
| python3 scripts/check-workspace-dag.py（3.12） | 0 / 0.87 | 0 / 0.52 | 0 / 0.54 | 0 / 0.55 |
| cargo test -p hex-daemon --locked --no-run | 0 / 32.69 | 0 / 29.74 | 0 / 12.75 | 0 / 13.64 |
| 鉴权进程烟测 | 0 / 8.30 | 0 / 4.34 | 0 / 7.10 | 0 / 4.13 |
| cargo test -p hex-daemon --locked -- --test-threads=6 | 101 / 45.52 | 101 / 171.55 | 0 / 183.13 | 0 / 177.29 |
| CARGO_INCREMENTAL=0 编译 daemon 测试 | 0 / 35.05 | 0 / 19.33 | 0 / 15.25 | 0 / 16.32 |
| 非增量鉴权进程烟测 | 0 / 5.91 | 0 / 4.94 | 0 / 4.84 | 0 / 4.87 |
| 非增量 daemon 第 1 轮 | 0 / 9.03 | 0 / 8.87 | 0 / 8.93 | 0 / 8.90 |
| 非增量 daemon 第 2 轮 | 0 / 8.76 | 0 / 9.61 | 0 / 9.29 | 0 / 9.29 |
| 非增量 daemon 第 3 轮 | 0 / 9.89 | 0 / 8.65 | 0 / 9.30 | 0 / 9.47 |
| 非增量 daemon 第 4 轮 | 0 / 8.76 | 0 / 8.91 | 0 / 8.76 | 0 / 9.31 |
| 非增量 daemon 第 5 轮 | 0 / 9.00 | 0 / 8.54 | 0 / 9.22 | 0 / 9.15 |

非增量五轮命令为 `CARGO_INCREMENTAL=0 nice -n 15 cargo test -p hex-daemon --test daemon --locked -- --test-threads=6`。全工作区格式检查在不属本次改动的 hex-core 21、hex-protocol 3、hex-telemetry 4 个文件返回 1。三点和净差已核实未动这些文件，禁止跨包格式化。

首版 3dce7d09 全包在 platform 停止，累计 73 通过、1 失败，后续目标未执行。cd04d65d 全包 411 通过、4 失败，未运行文档目标。314ab475 全包 426/426，含 wire 264/264 和文档 8/8。各版本的五轮非增量 daemon 结果独立列示，均未替代该版全包结果。早期失败、定向复跑和对照实验仅用于说明故障与修订历史。

## 129a2646 全包逐目标计数

只计每个顶层目标一次，过滤测试和子进程嵌套输出不另加。

| 目标 | 通过 | 失败 | 忽略 | 测试秒数 |
|---|---:|---:|---:|---:|
| src/lib.rs | 24 | 0 | 0 | 5.59 |
| src/main.rs | 0 | 0 | 0 | 0.00 |
| tests/auth.rs | 1 | 0 | 0 | 0.00 |
| tests/daemon.rs | 24 | 0 | 0 | 11.16 |
| tests/github.rs | 2 | 0 | 0 | 0.00 |
| tests/mcp.rs | 15 | 0 | 0 | 15.87 |
| tests/memory.rs | 8 | 0 | 0 | 1.14 |
| tests/platform.rs | 7 | 0 | 0 | 4.46 |
| tests/properties.rs | 4 | 0 | 0 | 7.00 |
| tests/pty.rs | 11 | 0 | 0 | 0.94 |
| tests/resume.rs | 11 | 0 | 0 | 6.14 |
| tests/scm.rs | 15 | 0 | 0 | 8.11 |
| tests/skills.rs | 1 | 0 | 0 | 0.01 |
| tests/store.rs | 11 | 0 | 0 | 0.66 |
| tests/subscription.rs | 2 | 0 | 0 | 2.45 |
| tests/upgrade.rs | 21 | 0 | 0 | 11.07 |
| tests/wire.rs | 265 | 0 | 0 | 74.44 |
| 文档测试 | 8 | 0 | 0 | 0.78 |

其中新增 wire 84 项，服务和选择 29、运行时 16、Bot 17、会话文件 22。其余新增 7 项为库内测试。浏览器组 6/6，含一个占位状态检查和五个真实冷启动用例，desktop auth 用时 236.71275 ms。门禁期间没有切换源码。

## 临时资源与缓存核对

门禁结束后确认没有进程使用本轮路径。对本次新建的专属 target 执行 `nice -n 15 cargo clean --locked --target-dir /Volumes/HexagonBuildCache/targets/w3-daemon-v3`，移除 70,107 个文件，28.8 GiB。已核对该目录、本轮七个外盘实验树、临时 HOME、CfT 归档和解包、临时夹具及 D 组交接的临时目录均已清除。保留忽略的工作区 D08 配置和外盘共享 sccache。`~/Library/Caches/Mozilla.sccache` 普通文件字节数之和在执行前后均为 3,038,830，增量 0 字节，`du -sk` 均为 2,996 KiB。

## 源码和测试变更清单

相对整合版的 60 个文件，以下省略前缀 `crates/hex-daemon/`。单独交付的第 61 个文件为本报告。

```text
src/auth/mod.rs
src/auth/workspace.rs
src/platform/mod.rs
src/platform/secrets.rs
src/platform/w3_power.rs
src/telemetry_store/subscription.rs
src/transport/logs/files.rs
src/transport/mod.rs
src/transport/runtime.rs
src/transport/wire/backends.rs
src/transport/wire/catalog.rs
src/transport/wire/compose.rs
src/transport/wire/compose/online.rs
src/transport/wire/mod.rs
src/transport/wire/multiplexer.rs
src/transport/wire/receipts.rs
src/transport/wire/recovery.rs
src/transport/wire/resources.rs
src/transport/wire/services.rs
src/transport/wire/sessions.rs
src/transport/wire/skills.rs
src/transport/wire/streams.rs
src/transport/wire/turns/handoff.rs
src/transport/wire/turns/live/grant.rs
src/transport/wire/turns/live/manual.rs
src/transport/wire/turns/live/mod.rs
src/transport/wire/turns/live/port.rs
src/transport/wire/turns/live/project.rs
src/transport/wire/turns/live/tool.rs
src/transport/wire/turns/mod.rs
src/transport/wire/turns/providers.rs
src/transport/wire/turns/selection.rs
src/transport/wire/usage.rs
src/transport/wire/w3_bots.rs
src/transport/wire/w3_bots/capabilities.rs
src/transport/wire/w3_bots/inbox.rs
src/transport/wire/w3_bots/patrol.rs
src/transport/wire/w3_runtime.rs
src/transport/wire/w3_runtime/update.rs
src/transport/wire/w3_work.rs
src/transport/wire/w3_work/files.rs
src/transport/wire/w3_work/ledger.rs
src/transport/wire/w3_work/ledger/interrupted.rs
src/transport/wire/worktrees.rs
src/upgrade/mod.rs
tests/fixture/live.rs
tests/platform.rs
tests/wire.rs
tests/wire/bindings.rs
tests/wire/live.rs
tests/wire/qa/browser.rs
tests/wire/qa/browser/r2.rs
tests/wire/qa/workspace.rs
tests/wire/w3_bots.rs
tests/wire/w3_runtime.rs
tests/wire/w3_runtime/recovery.rs
tests/wire/w3_services.rs
tests/wire/w3_services/review.rs
tests/wire/w3_work.rs
tests/wire/wave.rs
```

## 失败记录索引

下列为总装收集的失败输出标识、原日志 SHA-256 和原始计数或首条诊断。日志路径已相对化，保留冷启动首败、编译诊断、命令参数错误、格式差异与定向红测。g1、g2、g3、g4fmt、g4 分别对应 3dce7d09、cd04d65d、314ab475、77bf6a69 和 129a2646。临时原始日志未提交。协作者单独试验与引擎对照数据见上文。

```text
red1 d7c083281f04ef14b3a6df9fdbe263e5eea1ccdd548f0e75d85eb5f1e2983528 test result: FAILED. 0 passed; 9 failed; 0 ignored; 0 measured; 181 filtered out; finished in 6.28s
red_all 14fdfa8fa9d8368e6f77ceaec4e4a74acfaf7936a7f1ee3e304915b6589d9600 test result: FAILED. 0 passed; 9 failed; 0 ignored; 0 measured; 181 filtered out; finished in 6.28s
red_again 7ca8c0b20f1ebad1bd7c902ccb451c0bf1edc3e0f90ad335f1eac8570a587f33 test result: FAILED. 0 passed; 9 failed; 0 ignored; 0 measured; 181 filtered out; finished in 3.67s
red2 d1d25e8c9c362ad5e7b710d86de1ecada853b43928b156d6ee834c2ff9cc630a error[E0433]: cannot find module or crate `w3_bots` in this scope
red2b c4c68a991a9e27713ad03c87412e3b7a2408183d51fb7d8f4fce476e9bd226ef test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 196 filtered out; finished in 4.11s
red3 cf76d7f6d3461e74314a8fd6a20011c2f015b2c255ef0349f9f6b971c6693d90 test result: FAILED. 1 passed; 2 failed; 0 ignored; 0 measured; 196 filtered out; finished in 3.80s
build4 bbdf6abcc8a52563b68fa648459d292dd5a6854598a9e3cd99d9dc14e4152cb7 error: unused return value of `TempDir::keep` that must be used
green23 add64a2fd110db7b09c643d39f4c3c4b60c2ab4a89aa0089241ca3f316686250 test result: FAILED. 0 passed; 3 failed; 0 ignored; 0 measured; 213 filtered out; finished in 5.01s
green23b d4588ece3f3220d9ff108e8edf4ab32986e2925bec293c7f0d8507c548c17cd0 test result: FAILED. 1 passed; 2 failed; 0 ignored; 0 measured; 213 filtered out; finished in 0.38s
red4 55abb1c9d153a6ba70f1ebdd9a7132a4c5039308470bdf43567ed8d23ca3f6b4 test result: FAILED. 3 passed; 2 failed; 0 ignored; 0 measured; 213 filtered out; finished in 0.17s
green4 ae211d735abc048f6caa5ce4d89bb1a64265c1649e74e85fbd74f8583d71cd80 error[E0277]: `?` couldn't convert the error: `dyn StdError: Sized` is not satisfied
green4b 998c762e33fea3cc759a83ccd182fc9c87464c9dba9070ab7e5f14eaaa56db7e test result: FAILED. 5 passed; 2 failed; 0 ignored; 0 measured; 216 filtered out; finished in 7.00s
green5 354cfaf7e616983d14959bb7ab5ff053aa39f6951ce3929e4817584fd6ae977e test result: FAILED. 2 passed; 5 failed; 0 ignored; 0 measured; 216 filtered out; finished in 5.06s
red6 326359052d2d147038ac5b5f68a82684fd44393cf016c53565aa1b38fd415599 test result: FAILED. 2 passed; 6 failed; 0 ignored; 0 measured; 216 filtered out; finished in 5.09s
red6b ff3f6a63409dac416eb5863cc928d0841d4451696be2bebfc700af82bbe95bb2 test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 225 filtered out; finished in 0.59s
red7 4fb45e6fbb3c3602edeaa71ca77ac9c66483f3a5f255707152d41d3365c3f9f1 error[E0599]: no method named `with_service_effort` found for struct `hex_daemon::transport::HostServices` in the current scope
red7b 8ee5d9cee444297357a179c6d5a7c7345017c129516b53b078e25bda58e64591 error[E0659]: `core` is ambiguous
red7c 300007f1141103c35a0991a25204b151c248183a6339f6d55ac46e34a13331e0 test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 226 filtered out; finished in 6.48s
red8 aee579e95d35c6281c7ba6d918c8f548d53289aed22a715ad7e0a923bb6db7b1 test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 227 filtered out; finished in 5.21s
red8b 6d77cda272d6c821a2d937118dc760358b5e293355475ede150f4a96d3ca3b78 test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 227 filtered out; finished in 0.22s
red8c cc0eb7cd0dbfba14483f17a58006a706db3c13460a614e1ed72deeec0fcd5101 test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 227 filtered out; finished in 5.53s
red8d 6533d252a7cb51e46076423950c45ce09fcb4017bb37ca0bbf5419be1dcabad5 test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 227 filtered out; finished in 5.55s
red8e ac794adc061df01248a9c098f2b289ff5e3cdc8cc1117779107d26e701b9032a test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 227 filtered out; finished in 0.41s
premerge edb35c52e3bf275389960d9ecc528602066a0a6be3a67253f29034aab0e63ab1 test result: FAILED. 45 passed; 3 failed; 0 ignored; 0 measured; 181 filtered out; finished in 9.12s
red9 e08f76d3c44825d727e47172ca521334e5b411893500d7dda93e1f8c4013cac3 test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 229 filtered out; finished in 5.01s
red9b df49e560b6c64c4bcd4bbeb888b4c82d156cd2c269b98bc774411225d8fd5ae6 test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 229 filtered out; finished in 1.35s
red10 392ab305f4223a3ac714488cc687ee7a58cfd3cf7402ca211d15e06cb6e99088 test result: FAILED. 11 passed; 2 failed; 0 ignored; 0 measured; 224 filtered out; finished in 6.44s
bot_red 5f6d38c69696010cc9fa44d0e8d0d3a7daa360dc1835d4ca93d385d1d6710a35 test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 236 filtered out; finished in 0.16s
green10 77edd3f44b8f7192d547d964e597f07676d823bf9d8acb3cf0c24f33ecc426b8 test result: FAILED. 7 passed; 6 failed; 0 ignored; 0 measured; 225 filtered out; finished in 6.53s
red11 646f5d456cbc92f6f62f533f58c441226dd62172ad989e8b1c16d15809e8a713 error[E0425]: cannot find value `plan` in this scope
red11b dbf26cc85b986345d9da4e2c946140060b96f66a396213272a0480ad3e31380c error: unexpected argument 'ordinary_live_routes' found
red12 0df610b55152565d507b5f81b0984880f5b94ef3675be56463c1aab8c70b1b57 test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 238 filtered out; finished in 5.01s
red12b 65d12d03226e0ba9794e10a67a0cc3dc3874d28ab50630ad2f9921453d1f361e test result: FAILED. 0 passed; 2 failed; 0 ignored; 0 measured; 237 filtered out; finished in 0.99s
red13 126aab0e4bc6ab950791e430015f3b5b06761432373d26032221b373327b8c53 test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 239 filtered out; finished in 4.35s
g1/fmt_all a4ac7ca1e75a0f8c42acc4d98b695241451719cd8400ed63eb89d953a374ce0d Diff in crates/hex-core/src/auth.rs:75:
g1/full b5dd688730f0e99837ebbd4ec36190d983a46006ebada02cfcada9da8b1e97b2 test result: FAILED. 6 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 3.15s
platform_retry 9389b6c541aa0acc8228c27a274c035f470286324088fb266deeb03204c157b1 test result: FAILED. 6 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 3.19s
tty_repro 5b92c78d7d76fae1fb7dbdfcee8beb3263aa9618f4183be8ee48e071f741678e test result: FAILED. 2 passed; 5 failed; 0 ignored; 0 measured; 0 filtered out; finished in 2.71s / test result: FAILED. 2 passed; 5 failed; 0 ignored; 0 measured; 0 filtered out; finished in 2.63s
review_unit_red 73fe85d99757993d8dedc984eefae9353814f50009485d565e904c7df6fdd77b test result: FAILED. 0 passed; 3 failed; 0 ignored; 0 measured; 17 filtered out; finished in 0.00s
review_red ef7fe5ad2c908664f2932dfa16880e29eeba6aef3a57b86b1abf0693a694283e error[E0583]: file not found for module `review`
review_red2 0067b287b26f7e5824ae85138af76ce235552a3017d2cd81331f44caac161ee7 error[E0609]: no field `connector_id` on type `&hex_protocol::ConnectorView`
review_red3 6b1c4add15fe209ff8d0532a1022d7fe69bdc2f7f44b030972eee9d7309e3850 test result: FAILED. 1 passed; 5 failed; 0 ignored; 0 measured; 244 filtered out; finished in 0.22s
review_red4 83de9e3481d56bdbc2f3b3c5368e971daa22eed222c6b020bc2ccac3f2c34d6f test result: FAILED. 1 passed; 6 failed; 0 ignored; 0 measured; 244 filtered out; finished in 0.33s
review_fix 3541af25ffaca312d903755b7e25075de4d2528e4b658da57cbe8cf6f2797a5b test result: FAILED. 3 passed; 4 failed; 0 ignored; 0 measured; 248 filtered out; finished in 2.64s
review_fix2 e2b7fc68ad1e98778435372dda0dfacb08ac01e994ee9bc8c640aa167aa3d0c2 test result: FAILED. 15 passed; 7 failed; 0 ignored; 0 measured; 233 filtered out; finished in 11.05s
platform_revised c7336a8d6cd05ed26dc699ffe8fe2c73efc5bdcb13bcd666c66ccf5fe8e88771 test result: FAILED. 6 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 3.85s
catalog_is_not_auth_red b453ed21623ca85dd13f6fba54581a9243ea4129c8aa25302251a006bfa9a7b2 test result: FAILED. 2 passed; 1 failed; 0 ignored; 0 measured; 18 filtered out; finished in 0.00s
timeline_red fa18394acb8a5b9253f152a1831e997c823363e52bb9e5837464bc5f689b0fb0 error: unexpected argument 'v1_upgrade_and_rollback' found
platform_pair aa77acd18804f2146db317f87e1056ab7ef06dc3c83501649a8ab26b89172fb2 test result: FAILED. 4 passed; 3 failed; 0 ignored; 0 measured; 0 filtered out; finished in 8.62s
timeline_red2 65cd4a3465228c995929db0293b0560436cdb897a0e8f25c8c8747d32a686a74 test result: FAILED. 2 passed; 1 failed; 0 ignored; 0 measured; 255 filtered out; finished in 4.13s
review_more_red efc91ed9a110faa36dcc8f4bc985cf4bb99f2beddfe693bdf195dd3be2086a94 test result: FAILED. 0 passed; 2 failed; 0 ignored; 0 measured; 257 filtered out; finished in 0.24s
revjoint_wire bcc1625d0b5d9f113c6e370598cefe5061f94d94187b5b05895a8c5acdfefa12 test result: FAILED. 85 passed; 6 failed; 0 ignored; 0 measured; 169 filtered out; finished in 12.71s
local_visible_red a6e36b4e2a62e0c9c9b7a2afe32b951268effc95e08c47df67e925791f17858e test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 260 filtered out; finished in 3.62s
ready_green 682daa90368cfa5c6549f9fb2baef078fa1669a5b9aaa5f4b094518bc9a0f377 test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 260 filtered out; finished in 5.01s
g2/fmt_all ada8c52dc1723c1439b9fd0f172e889f3d0af249a681f98c312705bd70179a35 Diff in crates/hex-core/src/auth.rs:75:
g2/full 9d8e6ba9a8c569860f1ca0c420ea8bd48c8e5d4a53e5554823d23718562d80e4 test result: FAILED. 257 passed; 4 failed; 0 ignored; 0 measured; 0 filtered out; finished in 75.40s
g2/browser_six 8dbfe9c0747bc127edc848694d863f7ee7665027084bd5eebbf29cdeb24730f1 test result: FAILED. 5 passed; 1 failed; 0 ignored; 0 measured; 255 filtered out; finished in 26.50s
review_3red bc67ad94c4926efdfdc603fb4b57d1c7227fdac515f102fc4b5828dea39be63a test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 20 filtered out; finished in 0.25s / test result: FAILED. 1 passed; 7 failed; 0 ignored; 0 measured; 256 filtered out; finished in 5.43s
review_3stable 8474654473cc492abd8569fb7a722b7d164aec31496dbfa19ca2cc46d886e615 test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 20 filtered out; finished in 0.24s / test result: FAILED. 4 passed; 4 failed; 0 ignored; 0 measured; 256 filtered out; finished in 5.19s
review_3browsers 3b9a4b691d76cb195f461a2de82ad23a0ace1140d120b5af4bd4f5423b978b97 test result: FAILED. 5 passed; 1 failed; 0 ignored; 0 measured; 258 filtered out; finished in 36.35s
g3/fmt_all a4ac7ca1e75a0f8c42acc4d98b695241451719cd8400ed63eb89d953a374ce0d Diff in crates/hex-core/src/auth.rs:75:
review_4red e533a45637e46a5601bb5f39490f21021f2d04805c096a1576cc78c1543f9963 test result: FAILED. 0 passed; 2 failed; 0 ignored; 0 measured; 21 filtered out; finished in 0.99s / test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 263 filtered out; finished in 4.07s
review_4red2 42f270d0eb262cc20b7b6436d2f7d01f847c4cf16252bcc267933e3364e2de82 test result: FAILED. 0 passed; 2 failed; 0 ignored; 0 measured; 21 filtered out; finished in 0.39s
review_4undo 783d85d3df651d5b72a65eab543da3fa63f55013e4d332dbe84ed53ae27b8769 test result: FAILED. 0 passed; 2 failed; 0 ignored; 0 measured; 21 filtered out; finished in 0.30s
review_4green 1689a2098f7217b66c27b9e03e495a48358f937b54cd88d60740d35f40afd661 test result: FAILED. 0 passed; 2 failed; 0 ignored; 0 measured; 263 filtered out; finished in 5.01s
g4fmt/fmt 713c5121e14a25a0604b180a0701dab0ad12eedab8c2b8956421d6856f646270 Diff in crates/hex-daemon/src/transport/wire/w3_work/ledger/interrupted.rs:1:
g4/fmt_all 298929480750d45b81d7ca8ecbfcc97525442258f7635bdf98949624ceb2a3a5 Diff in crates/hex-core/src/auth.rs:75:
```
