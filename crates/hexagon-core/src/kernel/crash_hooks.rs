//! test-only crash injection（R1-SPEC §6.1）——生产 cfg 下编译为空。
//!
//! 纪律（spec 原文）：
//! - hook 只负责确定性地让子进程在语义边界 `process::exit(73)`；
//! - 不得用它们改变业务决策、跳过写盘或 mock SQLite；
//! - 注入点以 barrier/marker 触发，不靠 sleep。
//!
//! 机制（文件武装，不用 env 突变）：parent/child 在确定语义时刻把 hook
//! 名写入 `R1CRASH_FILE` 指向的文件——晚到的写覆盖早先空文件即「武装」。
//! hook 每击读一次文件：内容等于本 hook 名即 stdout 打 marker 后
//! exit(73)。文件武装跨线程可见且无环境变量竞态；「武装时机」本身
//! 是测试编排的一部分（例如 write 类注入点必须在 read 完成之后武装）。

pub const AFTER_PERMISSION_COMMIT: &str = "after_permission_commit_before_postcommit";
pub const AFTER_AUTHORIZATION_COMMIT: &str = "after_authorization_commit_before_postcommit";
pub const INSIDE_PERMISSION_TX: &str = "inside_permission_tx_before_commit";
pub const AFTER_LEASE_COMMIT: &str = "after_lease_commit_before_worker_spawn";
pub const WORKER_AFTER_IO: &str = "worker_after_io_before_completion";
pub const INSIDE_COMPLETION_TX: &str = "inside_completion_tx_before_commit";
pub const AFTER_COMPLETION_COMMIT: &str = "after_completion_commit_before_postcommit";
/// R2C-CRASH-MIDSTREAM（spec §9）：首个 intermediate checkpoint 落账后、
/// stream 中段死亡。确定性来源：checkpoint submit 是同步的（writer 队列
/// 内联返回 receipt），hook 在 sink 内触发——流阻塞在 sink 里不可能
/// 越过，checkpoint 已 durable 而 completion 未到达，两事实无竞态。
pub const WORKER_AFTER_CHECKPOINT: &str = "worker_after_checkpoint_midstream";

pub const CRASH_EXIT_CODE: i32 = 73;

#[cfg(test)]
pub fn maybe_exit(hook: &str) {
    if hook.is_empty() {
        return;
    }
    if std::env::var("HEXAGON_R1_CRASH_HARNESS").ok().as_deref() != Some("1") {
        return;
    }
    let Ok(path) = std::env::var("R1CRASH_FILE") else {
        return;
    };
    // 未武装（文件不存在/内容不符）即无操作——这不是 sleep 模拟，是
    // barrier：武装动作与语义边界的先后关系由测试编排保证（spec §6.1）。
    let Ok(armed) = std::fs::read_to_string(&path) else {
        return;
    };
    if armed.trim() != hook {
        return;
    }
    println!("R1CRASH_MARKER:{hook}");
    let _ = std::io::Write::flush(&mut std::io::stdout());
    std::process::exit(CRASH_EXIT_CODE);
}

#[cfg(not(test))]
#[inline(always)]
pub fn maybe_exit(_hook: &str) {}
