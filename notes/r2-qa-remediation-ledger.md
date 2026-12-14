# R2 QA-FAIL remediation 台账补项（QA 封口验收 small items 全件）

生成锚：remediation 期 HEAD fc8406d 起。五件逐一销账，口径=执行或诚实标未执行，无中间态。

## 1. real-provider smoke——**未执行（诚实标）**

- spec 定位（§4/§10 原文）：「每协议一条真实供应商 smoke——真人触发、非门禁、凭证自理。
  结果进验收报告，不进 CI 门禁」——非门禁件，spec 明示。
- 未执行原因（环境核证非裁量）：本证据环境无任何真实供应商凭证——`~/.config/hexagon/providers.json`
  唯一配置是 probe 指向 `http://127.0.0.1:9`（dead-probe，非真实服务）；环境变量/keychain
  无 dashscope/openai/anthropic/volc 条目。spec「凭证自理」即凭证不在证据环境资产内，
  自造凭证越权。
- 结论：cassette parity 已证 adapter 形状假设不自证循环的全部机检面；真实供应商 smoke
  残留风险=SSE 形状/usage 位置/error 形状对真实服务的漂移——该风险随本台账诚实披露，
  执行窗口留给持凭证者（owner/PM 人肉触发），不阻塞封口。

## 2. 权威腿 9 ignored 逐项（test binary `--ignored --list` 实证，非源扫描推估）

| # | 测试 | ignore 理由（源码 annotation 原文摘要） |
|---|---|---|
| 1 | api::browser_verify_tests::browser_verify_real_file_entry_dom_keyboard_and_failure | real Firefox：HEXAGON_BROWSER_RUNTIME 指定已验运行时显式跑 |
| 2 | api::browser_verify_tests::browser_verify_real_hung_page_times_out_without_leftovers | 同上 |
| 3 | api::dependency_fetch_tests::dependency_fetch_real_chain_installs_offline_and_reports_scripts | real network 显式跑 |
| 4 | api::quality_tests::quality_browser_starts_real_firefox_inside_terminal_sandbox | 需本地 Playwright Firefox runtime，browser QA 期间显式跑 |
| 5 | api::quality_tests::sandbox_browser_timeout_and_cancellation_leave_no_running_browser_or_late_writes | 同上 |
| 6 | api::tests::scoped_search_large_repository_benchmark | 建 50100 文件，性能证据显式跑 |
| 7 | open_with::tests::list_this_machine | 本机环境枚举探针（无 annotation 原文，性质=机器依存） |
| 8 | sandbox::tests::sandbox_node_can_verify_public_registry_tls | 需已装 Node+公网 npm registry |
| 9 | search::tests::index_discovery_large_repository_benchmark | 建 50100 文件，性能证据显式跑 |

全 9 件均为**显式触发型证据测试**（真实浏览器/真实网络/重型性能基准/机器依存探针），
无一件是「被跳过的失败测试」——ignore 语义干净，不遮蔽任何红。

## 3. 权威全量腿 dirty-state 诚实登记

- 权威腿执行时工作树含 untracked 文件 `crates/hexagon-core/tests/kani_proofs.rs` 与
  `notes/kani-spike-report.md`（非本批次资产——kani 形式化 spike 遗留，台账登记不接管）。
- 影响面：`cargo test --workspace` 把 tests/kani_proofs.rs 作为 integration target **编译**
  （clippy 输出实证 `test "kani_proofs"` target 存在+`unexpected cfg condition name: kani`
  warning）；其内容全部 cfg(kani) 门控——非 kani 编译下测试数为零，**2609 计数不受混入**，
  但编译面与 warning 面确含 untracked 成分。权威腿结论效力不受影响（计数/通过面干净），
  登记备查。
- 另：权威腿 cargo 面有 warnings 在场（非 -D 门禁态），逐条未入证据包——诚实登记此缺口。

## 4. walkthrough 方法面回写（artifact 面 vs spec 字面差异）

- spec §10.6 字面方法：未参与编写工程师只读 spec+decider.rs+writer.rs，90 分钟独立答
  8 问（含 2 对抗陷阱），<7/8 即红。
- 我侧可证实事实：PM 编排闭环、受试者=平台原生工程师、判词 8/8 PASS、我全程回避、
  键外发现（image 静窗不对称）在 Q8 答题产出。答卷副本与评卷链在 PM 批次档案
  （QA 裁决原文：「walkthrough 答卷我有副本在评卷链可补档」）。
- 差异本身：执行细目（实际计时时长/受试者实际阅读范围是否越出三件套/陷阱题审定记录）
  不在我侧证据资产内——原证据包 §4 措辞隐含 spec 字面方法已核证，超出我侧证据力。
  回写动作（随证据包修订落）：§4 改如实声明——方法执行面属 PM 编排档案，我侧证据力
  限于判词转述+键外发现闭环核验；逐字执行细节以 PM 答卷档案为准补档。

## 5. strangler 截尾修正不可复核性——入诚实清单

- 事实：strangler 结论 +2.9% 依赖 rc=101 截断修正（npm test && 链截断腿按 140s 加法修正）。
  修正原始数据 `/tmp/strangler-measure/results.jsonl`+每腿全日志随 /tmp 灭失**不可复核**——
  幸存件仅 notes/r2-p6-strangler-artifact.md 分析终稿（含修正方法论声明与原始 wall 表）。
- 诚实清单条目：修正的加法常数（140s）与截断判定（finished 行在但后续腿未执行）当前
  只有终稿自述为证，无 raw 可重算。影响评估：修正方向保守偏大（加法上界非交织实测，
  利于闸不利于己）——偏差方向不利己则证据瑕疵不造福结论，但不可复核性本身如实披露。
- B2 新规后同类闸门原始证据一律双写 durable，本条目是新规立法的历史动因之一。
