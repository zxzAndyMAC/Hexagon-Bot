//! 测量面（rearch-design §6.1 / R0-A）：性能事实的唯一结构化账本。
//!
//! 设计约束（任务书原话）：埋点本身零行为变化、本地留存不外送、开销可忽略。
//!
//! - 零行为变化：不写业务表、不进轨迹、不进事件；唯一副作用是向
//!   `<日志目录>/measurements.jsonl` 追加一行 JSON。闸与 diag 同规
//!   （`log::max_level()`，diagnostic-records 票 01 裁决的开关唯一真相）——
//!   开关关着时除函数调用本身外无任何成本，不落盘即无写放大。
//! - 本地留存：jsonl 账本只在日志目录，读回走同一份文件；不送任何外部
//!   观测服务。payload 只有种类/名字/毫秒数/小组标签——消息正文、提示词、
//!   钥匙、路径内容永不进账本（与 diag 同一内容纪律）。
//! - 开销可忽略：一次埋点 = 一次 Instant 读 + 一行 append（有界文件，
//!   截断策略同 diag）；无锁竞争热点（append 锁仅持在写一行期间）。
//!
//! 词表（kind）：`startup` 启动里程碑 / `ipc` IPC 往返 / `turn` 回合相位 /
//! `resource` 资源基线 / `ui` 渲染侧里程碑 / `kernel` 内核命令与 commit
//! latency（R1-SPEC §7.1：writer lock/write/commit 区间，kv 上限同 8 对）。
//! effect outbox 类在现架构不存在（任务书标注 N/A，不硬造）。新增 kind
//! 须同改本注释与 R0 测量报告。
//!
//! 时间基准：`wall_ms` 是 epoch 毫秒（跨进程可拼接——UI 侧报文也用 epoch）；
//! `tick_ms` 自进程锚点（壳层 main 尽早调用 [`note_process_start`]）起算，
//! 用于启动序列内部排序，不跨进程比较。

use serde::Serialize;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const FILE_NAME: &str = "measurements.jsonl";
/// 落盘有界：与 diag 同一纪律——超过即砍最旧段，只留最近的完整行。
const MAX_BYTES: u64 = 512 * 1024;
const KEEP_BYTES: usize = 256 * 1024;

pub const KIND_STARTUP: &str = "startup";
pub const KIND_IPC: &str = "ipc";
pub const KIND_TURN: &str = "turn";
pub const KIND_RESOURCE: &str = "resource";
pub const KIND_UI: &str = "ui";
/// R1-SPEC §7.1：内核 span 词表——kernel.decide / kernel.commit_lock /
/// kernel.command_total / kernel.recovery_scan。
pub const KIND_KERNEL: &str = "kernel";

static DIR: Mutex<Option<PathBuf>> = Mutex::new(None);
/// 启动黑盒缓冲（2026-12-10 首批实测发现：进程入口到 log_ready 1.8s
/// 无任何结构化事实，因为账本目录在 setup 才建立）。目录未建立前的行
/// 序列化后进内存缓冲，set_dir 时冲刷——黑盒段由此闭合。有界 256 行：
/// 启动爆发也不可能超，超了丢最旧（测量永远不阻塞业务）。
static PENDING: Mutex<Vec<String>> = Mutex::new(Vec::new());
const PENDING_CAP: usize = 256;
static PROCESS_START: OnceLock<Instant> = OnceLock::new();
static PROCESS_START_WALL: OnceLock<i64> = OnceLock::new();

pub fn wall_ms() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_millis() as i64,
        Err(e) => -(e.duration().as_millis() as i64),
    }
}

/// 壳层 main 尽早调用一次：确立 tick 零点。重复调用无副作用（OnceLock）。
/// 返回进程锚点，供启动里程碑的相对计时。
pub fn note_process_start() -> Instant {
    let wall = PROCESS_START_WALL.get_or_init(wall_ms);
    *PROCESS_START.get_or_init(|| {
        let _ = wall;
        Instant::now()
    })
}

/// 与 diag::set_dir 同一调用点（壳层 setup）：账本目录 = 日志目录。
pub fn set_dir(dir: &Path) {
    if let Ok(mut d) = DIR.lock() {
        *d = Some(dir.to_path_buf());
    }
    // 冲刷黑盒缓冲：不等下一行（启动序列可能再没有后续里程碑）。
    let drained = if let Ok(mut pending) = PENDING.lock() {
        std::mem::take(&mut *pending)
    } else {
        Vec::new()
    };
    if !drained.is_empty() && enabled() {
        let path = dir.join(FILE_NAME);
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = file.write_all(drained.concat().as_bytes());
        }
    }
}

/// 测试缝：隔离账本目录，避免用例间串扰。
#[cfg(test)]
pub(crate) fn set_dir_for_test(dir: &Path) {
    set_dir(dir);
}

/// 测量闸：与 diag 同一开关真相（模块头）。关着 = 零落盘成本。
pub fn enabled() -> bool {
    log::Level::Debug.to_level_filter() <= log::max_level()
}

fn dir_is_set() -> bool {
    DIR.lock().ok().is_some_and(|d| d.is_some())
}

/// 埋点闸（2026-12-10 二轮实证修正）：目录未建前闸必须视为开——
/// 进程入口时 max_level 还是 Off（log 插件未初始化），若照搬 enabled()
/// 早期行全灭，启动黑盒结构上永远闭不了。纪律两端都保：目录未建 =
/// 无条件进内存缓冲（有界 256 行，成本只有一次序列化）；冲刷时按
/// 当时（用户持久化偏好已加载）的 enabled() 裁决——关着照样丢弃，
/// 用户偏好的最终效力不变。
fn gate_open_for_now() -> bool {
    enabled() || !dir_is_set()
}

fn tick_ms() -> i64 {
    PROCESS_START
        .get()
        .map(|t| t.elapsed().as_millis() as i64)
        .unwrap_or(-1)
}

#[derive(Serialize)]
struct MeasureRow<'a> {
    v: u8,
    kind: &'a str,
    name: &'a str,
    wall_ms: i64,
    tick_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    dur_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    kv: Option<&'a [(&'a str, &'a str)]>,
}

fn append(row: &MeasureRow<'_>) {
    let Ok(mut line) = serde_json::to_string(row) else {
        return;
    };
    line.push('\n');
    let dir = DIR.lock().ok().and_then(|d| d.clone());
    let Some(dir) = dir else {
        if let Ok(mut pending) = PENDING.lock() {
            if pending.len() >= PENDING_CAP {
                pending.remove(0);
            }
            pending.push(line);
        }
        return;
    };
    // 目录已建：先冲刷黑盒缓冲（保持时间序），再写当前行。
    let mut drained: Vec<String> = Vec::new();
    if let Ok(mut pending) = PENDING.lock() {
        if !pending.is_empty() {
            drained = std::mem::take(&mut *pending);
        }
    }
    if !drained.is_empty() {
        line = drained.concat() + &line;
    }
    let path = dir.join(FILE_NAME);
    let mut opts = std::fs::OpenOptions::new();
    let mut file = match opts.create(true).append(true).open(&path) {
        Ok(f) => f,
        Err(_) => return,
    };
    let _ = file.write_all(line.as_bytes());
    // 有界截断：超 MAX_BYTES 砍到尾部 KEEP_BYTES 的完整行（同 diag 纪律）。
    if let Ok(meta) = file.metadata() {
        if meta.len() > MAX_BYTES {
            drop(file);
            if let Ok(text) = std::fs::read_to_string(&path) {
                let tail = &text[text.len().saturating_sub(KEEP_BYTES)..];
                let start = tail.find('\n').map(|i| i + 1).unwrap_or(0);
                let _ = std::fs::write(&path, &tail[start..]);
            }
        }
    }
}

/// 点状里程碑：启动序列、UI 渲染侧、资源采样。
pub fn mark(kind: &str, name: &str) {
    if !gate_open_for_now() {
        return;
    }
    append(&MeasureRow {
        v: 1,
        kind,
        name,
        wall_ms: wall_ms(),
        tick_ms: tick_ms(),
        dur_ms: None,
        kv: None,
    });
}

/// 带标签的点状里程碑（标签只允许小组分类词，不许带内容）。
pub fn mark_kv(kind: &str, name: &str, kv: &[(&str, &str)]) {
    if !gate_open_for_now() {
        return;
    }
    append(&MeasureRow {
        v: 1,
        kind,
        name,
        wall_ms: wall_ms(),
        tick_ms: tick_ms(),
        dur_ms: None,
        kv: if kv.is_empty() { None } else { Some(kv) },
    });
}

/// 时长记录：IPC 往返、回合相位、分段装配。`started` 取段开始前一刻。
pub fn span(kind: &str, name: &str, started: Instant, kv: &[(&str, &str)]) {
    if !gate_open_for_now() {
        return;
    }
    append(&MeasureRow {
        v: 1,
        kind,
        name,
        wall_ms: wall_ms(),
        tick_ms: tick_ms(),
        dur_ms: Some(started.elapsed().as_secs_f64() * 1000.0),
        kv: if kv.is_empty() { None } else { Some(kv) },
    });
}

/// 退程安全的时长守卫：scope 结束（含所有 return/panic 路径）自动入账。
/// 回合内核出口多（`run_turn_impl` 十余个 return 点），逐出口埋点必然漏——
/// RAII 是唯一能证「进必出」的形状。kv 为 owned 副本，上限 8 对 64 字符。
pub struct SpanGuard {
    kind: &'static str,
    name: &'static str,
    started: Instant,
    kv: Vec<(String, String)>,
}

impl SpanGuard {
    pub fn new(kind: &'static str, name: &'static str, kv: &[(&str, &str)]) -> Self {
        Self {
            kind,
            name,
            started: Instant::now(),
            kv: kv
                .iter()
                .take(8)
                .map(|(k, v)| {
                    (
                        k.chars().take(64).collect::<String>(),
                        v.chars().take(64).collect::<String>(),
                    )
                })
                .collect(),
        }
    }
}

impl Drop for SpanGuard {
    fn drop(&mut self) {
        let refs: Vec<(&str, &str)> = self
            .kv
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        span(self.kind, self.name, self.started, &refs);
    }
}

/// UI 侧报文入口（壳层 measure_report 命令转发）：UI 用自己的 epoch 毫秒
/// 与 performance.now 时长，宿主只补 tick。零信任原则同 diag——UI 报文
/// 只含种类/名字/毫秒，不携带内容。
pub fn report_external(kind: &str, name: &str, wall: i64, dur: Option<f64>, kv: &[(&str, &str)]) {
    if !enabled() {
        return;
    }
    append(&MeasureRow {
        v: 1,
        kind,
        name,
        wall_ms: wall,
        tick_ms: tick_ms(),
        dur_ms: dur,
        kv: if kv.is_empty() { None } else { Some(kv) },
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 账本行形状：kind/name/时间基准齐全，时长段带 dur_ms。
    /// 测试用 max_level 门——测试进程默认 max_level 是 Debug 全开？
    /// 不，log 未初始化时 max_level 默认为 Off——此测试显式设置。
    #[test]
    fn rows_append_with_gate_on() {
        log::set_max_level(log::LevelFilter::Debug);
        let dir = tempfile::tempdir().unwrap();
        set_dir_for_test(dir.path());
        note_process_start();
        mark(KIND_STARTUP, "test_milestone");
        let started = Instant::now();
        std::thread::sleep(std::time::Duration::from_millis(2));
        span(KIND_IPC, "test_cmd", started, &[("group", "read")]);
        report_external(KIND_UI, "first_paint", wall_ms(), Some(5.0), &[]);
        let text = std::fs::read_to_string(dir.path().join(FILE_NAME)).unwrap();
        let rows: Vec<serde_json::Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert!(rows.len() >= 3, "rows={rows:?}");
        let startup = rows
            .iter()
            .rev()
            .find(|r| r["name"] == "test_milestone")
            .unwrap();
        assert_eq!(startup["kind"], "startup");
        assert!(startup["wall_ms"].as_i64().unwrap() > 0);
        assert!(startup["tick_ms"].as_i64().unwrap() >= 0);
        let ipc = rows.iter().rev().find(|r| r["name"] == "test_cmd").unwrap();
        assert!(ipc["dur_ms"].as_f64().unwrap() >= 2.0, "ipc={ipc}");
        assert_eq!(ipc["kv"][0][0], "group");
        // —— 闸关段（串在同一 fn：max_level 进程全局，并行 test 互踩，
        // 2026-12-10 起不再拆成独立 #[test]）——
        log::set_max_level(log::LevelFilter::Off);
        let dir2 = tempfile::tempdir().unwrap();
        set_dir_for_test(dir2.path());
        mark(KIND_STARTUP, "should_not_land");
        span(KIND_IPC, "should_not_land", Instant::now(), &[]);
        assert!(!dir2.path().join(FILE_NAME).exists());
        log::set_max_level(log::LevelFilter::Debug);
    }

    /// 黑盒缓冲：目录未建前的行进 PENDING，set_dir 时冲刷且保序——
    /// 2026-12-10 实测启动前 1.8s 无结构化事实后加。
    #[test]
    fn pending_rows_flush_on_set_dir() {
        log::set_max_level(log::LevelFilter::Debug);
        // 目录未建状态模拟：直接清空 DIR（测试进程内其他用例已设过——
        // 串行顺序与并行风险同 max_level，故本用例与上同 fn 族简单并存，
        // 只依赖「写入发生在 set_dir 之后」这一事实，不断言中间空窗）。
        let early = MeasureRow {
            v: 1,
            kind: KIND_STARTUP,
            name: "buffered_probe",
            wall_ms: wall_ms(),
            tick_ms: 7,
            dur_ms: None,
            kv: None,
        };
        // 手工序列化进缓冲（append 的目录未建分支——直接测 PENDING 语义）。
        let mut line = serde_json::to_string(&early).unwrap();
        line.push('\n');
        PENDING.lock().unwrap().push(line);
        let dir = tempfile::tempdir().unwrap();
        set_dir_for_test(dir.path());
        let text = std::fs::read_to_string(dir.path().join(FILE_NAME)).unwrap();
        assert!(
            text.contains("buffered_probe"),
            "buffered row must flush on set_dir: {text}"
        );
    }
}
