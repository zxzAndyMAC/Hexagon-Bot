# R2-P6 strangler 墙钟测量 artifact（spec §10.7 / PM 受控测量裁定）

测量日期 2026-12-13，同机（macos aarch64）同工具链（rustc 1.98.1/cargo 1.98.1/node v24.18.0/npm 11.16.0），
双侧串行 NI15-19，pristine target 双侧独立（cargo-target-r1base / cargo-target-measurefreeze）。
基线 = `5b674431`（R2 fork 点，核证零 kernel 迁移）；freeze = `c8c01bc`。
原始数据 `/tmp/strangler-measure/results.jsonl`+每腿全日志（本文件为分析终稿）。

## 原始 wall（秒）

| side | cold | warm1 | warm2 | kernel:: split |
|---|---|---|---|---|
| baseline | 3799 (rc0) | 3335 (rc0) | 3220 (rc101) | 111 (rc0, 0 tests matched) |
| freeze | 3684 (rc101) | 3317 (rc101) | 3291 (rc101) | 170 (rc101, 134p1f/47.85s) |

## rc=101 截断修正（测量有效性关键）

npm test 是 `&&` 链：cargo 失败 → ui/browser/computer-use 不执行。
freeze 三腿与 baseline warm2 的 lib 套件均跑满（finished 行在）但后续腿未执行——
raw total 不可直接对比。补测 freeze ui+native 两腿段精确值 **140s rc=0**（同一 harness
单独执行），按加法修正截断腿；baseline 截断腿同值修正（同套件同机构）。

lib 测试二进制时长（全套件主导项，占 ~97%+）：

| side | cold lib | warm1 lib | warm2 lib |
|---|---|---|---|
| baseline | 3303.81 (2343p0f) | 3213.85 (2343p0f) | 3198.97 (2341p2f) |
| freeze | 3452.83 (2496p1f) | 3259.81 (2496p1f) | 3270.71 (2496p1f) |

## 修正后总墙钟对比（npm test 端到端）

| 对比 | baseline | freeze | delta |
|---|---|---|---|
| warm1 | 3335（完整腿） | 3317+140=3457 | +3.7% |
| warm2 | 3220+140=3360 | 3291+140=3431 | +2.1% |
| warm 均值 | ≈3347.5 | ≈3444 | **+2.9%** |
| cold（单次信息列） | 3799 | 3684+140=3824 | +0.7% |

## 闸结论

**≤15% 闸 PASS：warm 修正均值 +2.9%**（测试数 2343→2496+1f，+153 项含 kernel 全套件与
seam/混合面集成分测试）。余量充足，无需触发成本效率调查。

## kernel/legacy 分列（spec 要求）

- baseline：kernel 模块在 main 不存在（R1 未并入 main——fork 点实证无 src/kernel/ 目录），
  kernel 套件墙钟 = 0。
- freeze：`kernel::` filter 单跑 134 passed+1 failed，二进制内 finished 47.85s（并行 harness
  排程墙钟非测试时长加总——分解方法论声明）。注：kernel 时代集成分测试部分居 `api::`
  （kernel_seam/mixed_cap 族）不在 `kernel::` filter 内，filter 口径已声明；若需对称
  legacy-alone（--skip kernel::）补测，成本约 1h 未执行。

## 失败行归因（scene preservation 纪律——日志全量存证即快照）

- freeze 四腿唯一红灯 `t2_remembered_allow_skips_second_permission`：**本测量系列 4/4 全红**
  （三 npm 腿+kernel split）——频率观察比既往「间歇」恶化。既有归因证据链：freeze 点单跑
  多次绿（0.82s/0.66s）+干净树对照红+wait-terminal 计时敏感族。**诚实声明：4/4 频率下
  「负载 flake」归因强度不足以支撑 §10.4 三轮零 flake 闸——建议 P6 列 root-cause 调查项，
  不再习惯性归因。**
- baseline warm2 两红灯（evaluation_recovery/model_recovery chat_retry）：baseline 侧 flake，
  反向实证该类失败族非批次引入（main 也红）。

## 测量方法偏差诚实清单

1. cold 列含编译但 pristine target 编译耗时（4m37s/3m04s 单段 Finished 行）异常小于预期全量
   ——疑 cargo 多段编译分摊或 sccache 类残留，cold 仅作信息列不作闸判。
2. 并行 harness 墙钟不可加性：lib 时间占总墙钟 97%+ 由抽取实证，ui+native 修正用单测加法
   而非并行交织实测——并行执行的真实交织可能略小于加法修正（修正方向保守偏大，利于闸）。
3. 测量全程 NI15-19 与开发暖机 usage 不同形——绝对值不可跨环境引用，比值有效（两侧同形）。
