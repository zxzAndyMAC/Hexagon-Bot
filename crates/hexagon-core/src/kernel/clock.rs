//! runtime 时钟抽象（R2 spec v1.5 §5.3）：lease liveness 判定全部经本接缝。
//!
//! 纪律：
//! - 生产 = Realtime（wall ms）；测试 = FakeClock injection（deterministic，
//!   禁 sleep——fake clock 矩阵的存在理由就是消除真实等待）。
//! - 时钟在 runtime/dispatcher 边界，不进 decider：scan command 的 wall 由
//!   caller 盖章（envelope.received_wall_ms），decider 纯性不破。
//! - 墙钟回跳/前跳是现实（NTP 修正）：fake clock 必须能 set 任意值（含
//!   倒退）以驱动 R2C-CLOCK-SKEW 矩阵行。expiry 判定的单调稳健性语义在
//!   decider（只用 scan 时刻快照比较），不在时钟本身。

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

#[derive(Clone)]
pub enum Clock {
    Realtime,
    Fake(FakeClock),
}

impl Clock {
    pub fn now_ms(&self) -> i64 {
        match self {
            Clock::Realtime => super::measure_wall_ms(),
            Clock::Fake(f) => f.now_ms(),
        }
    }
}

/// 测试注入时钟。Arc 共享——harness 持有副本推进/回拨，runtime 内副本读
/// 到的即是 harness 控制的同一时刻（deterministic 控制流，无 sleep）。
#[derive(Clone)]
pub struct FakeClock {
    current: Arc<AtomicI64>,
}

impl FakeClock {
    pub fn new(start_ms: i64) -> Self {
        Self {
            current: Arc::new(AtomicI64::new(start_ms)),
        }
    }
    pub fn now_ms(&self) -> i64 {
        self.current.load(Ordering::SeqCst)
    }
    /// 单调推进——expiry 矩阵的正常路径。
    pub fn advance_ms(&self, delta_ms: i64) {
        self.current.fetch_add(delta_ms, Ordering::SeqCst);
    }
    /// 任意设置（含倒退）——R2C-CLOCK-SKEW 墙钟回跳/前跳注入的唯一通道。
    pub fn set_ms(&self, wall_ms: i64) {
        self.current.store(wall_ms, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_clock_advance_and_skew() {
        let c = FakeClock::new(1_000);
        assert_eq!(c.now_ms(), 1_000);
        c.advance_ms(500);
        assert_eq!(c.now_ms(), 1_500);
        // 回跳（NTP 修正方向）合法——时钟本身不做单调承诺，稳健性归 decider。
        c.set_ms(900);
        assert_eq!(c.now_ms(), 900);
        // clone 共享同一时刻（runtime/harness 双持语义）。
        let c2 = c.clone();
        c2.advance_ms(100);
        assert_eq!(c.now_ms(), 1_000);
    }

    #[test]
    fn realtime_clock_is_wall() {
        let before = super::super::measure_wall_ms();
        let v = Clock::Realtime.now_ms();
        let after = super::super::measure_wall_ms();
        assert!(before <= v && v <= after);
    }
}
