//! Compile-time and thread-local monotonic lock hierarchy (`L1 < L2 < L3 < L4 < L5`).
//! Holding `L4` and calling `L3::lock_after` fails at compile time:
//! ```compile_fail
//! use hex_core::lock_hierarchy::{LOCK_LEVEL_TURN_START, LOCK_LEVEL_WORKTREE_LEASE, OrderedMutex};
//! let (l4, l3) = (OrderedMutex::<LOCK_LEVEL_TURN_START, u32>::new(0), OrderedMutex::<LOCK_LEVEL_WORKTREE_LEASE, u32>::new(0));
//! if let Ok(g4) = l4.lock() { let _ = l3.lock_after(g4.token()); }
//! ```
//! Holding `L3` and calling `L3::lock_after` also fails at compile time:
//! ```compile_fail
//! use hex_core::lock_hierarchy::{LOCK_LEVEL_WORKTREE_LEASE, OrderedMutex};
//! let (a, b) = (OrderedMutex::<LOCK_LEVEL_WORKTREE_LEASE, u32>::new(0), OrderedMutex::<LOCK_LEVEL_WORKTREE_LEASE, u32>::new(0));
//! if let Ok(ga) = a.lock() { let _ = b.lock_after(ga.token()); }
//! ```
//! Positive control (ascending `L1 -> L3 -> L4` compiles and runs):
//! ```
//! use hex_core::lock_hierarchy::{LOCK_LEVEL_DELETION, LOCK_LEVEL_TURN_START, LOCK_LEVEL_WORKTREE_LEASE, OrderedMutex};
//! let (l1, l3, l4) = (OrderedMutex::<LOCK_LEVEL_DELETION, u32>::new(1), OrderedMutex::<LOCK_LEVEL_WORKTREE_LEASE, u32>::new(3), OrderedMutex::<LOCK_LEVEL_TURN_START, u32>::new(4));
//! if let Ok(g1) = l1.lock() { if let Ok(g3) = l3.lock_after(g1.token()) { if let Ok(g4) = l4.lock_after(g3.token()) { assert_eq!(*g1 + *g3 + *g4, 8); } } }
//! ```
use core::cell::RefCell;
use core::fmt;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
use std::sync::{
    Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard, TryLockError, TryLockResult,
};
pub const LOCK_LEVEL_DELETION: u8 = 1;
pub const LOCK_LEVEL_COMMON_DIR: u8 = 2;
pub const LOCK_LEVEL_WORKTREE_LEASE: u8 = 3;
pub const LOCK_LEVEL_TURN_START: u8 = 4;
pub const LOCK_LEVEL_CHECKOUT: u8 = 5;
pub type DeletionMutex<T> = OrderedMutex<LOCK_LEVEL_DELETION, T>;
pub type CommonDirMutex<T> = OrderedMutex<LOCK_LEVEL_COMMON_DIR, T>;
pub type WorktreeLeaseMutex<T> = OrderedMutex<LOCK_LEVEL_WORKTREE_LEASE, T>;
pub type TurnStartMutex<T> = OrderedMutex<LOCK_LEVEL_TURN_START, T>;
pub type CheckoutMutex<T> = OrderedMutex<LOCK_LEVEL_CHECKOUT, T>;

/// Compile-time proof that `PREV < NEXT` in the monotonic lock hierarchy.
pub struct AssertAscending<const PREV: u8, const NEXT: u8>;
impl<const PREV: u8, const NEXT: u8> AssertAscending<PREV, NEXT> {
    pub const OK: () = assert!(PREV < NEXT, "lock hierarchy violation");
    #[inline(always)]
    const fn verify() {
        Self::OK
    }
}
/// Zero-sized, non-`Send`, unforgeable proof token tied to a live guard at `LEVEL`.
pub struct LockToken<const LEVEL: u8>(PhantomData<*const ()>);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LockOrderError {
    OrderViolation { held_max: u8, requested: u8 },
    Poisoned { level: u8 },
    WouldBlock { level: u8 },
}
impl fmt::Display for LockOrderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "lock hierarchy error: {self:?}")
    }
}
impl std::error::Error for LockOrderError {}
type Res<T> = Result<T, LockOrderError>;
thread_local! {
    static HELD_LEVELS: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

fn acquire<const L: u8, G>(f: impl FnOnce() -> TryLockResult<G>) -> Res<OrderedGuard<L, G>> {
    let max = HELD_LEVELS.with(|c| c.borrow().iter().copied().max());
    if let Some(held_max) = max.filter(|&m| m >= L) {
        return Err(LockOrderError::OrderViolation {
            held_max,
            requested: L,
        });
    }
    match f() {
        Ok(guard) => {
            HELD_LEVELS.with(|c| c.borrow_mut().push(L));
            Ok(OrderedGuard(guard, LockToken(PhantomData)))
        }
        Err(TryLockError::WouldBlock) => Err(LockOrderError::WouldBlock { level: L }),
        Err(TryLockError::Poisoned(_)) => Err(LockOrderError::Poisoned { level: L }),
    }
}

/// Returns the lock levels currently held on the calling thread.
#[must_use]
pub fn held_lock_levels() -> Vec<u8> {
    HELD_LEVELS.with(|c| c.borrow().clone())
}

pub struct OrderedGuard<const LEVEL: u8, G>(G, LockToken<LEVEL>);
pub type OrderedMutexGuard<'a, const L: u8, T> = OrderedGuard<L, MutexGuard<'a, T>>;
pub type OrderedRwLockReadGuard<'a, const L: u8, T> = OrderedGuard<L, RwLockReadGuard<'a, T>>;
pub type OrderedRwLockWriteGuard<'a, const L: u8, T> = OrderedGuard<L, RwLockWriteGuard<'a, T>>;

impl<const LEVEL: u8, G> OrderedGuard<LEVEL, G> {
    #[must_use]
    pub const fn token(&self) -> &LockToken<LEVEL> {
        &self.1
    }
}
impl<const LEVEL: u8, G: Deref> Deref for OrderedGuard<LEVEL, G> {
    type Target = G::Target;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl<const LEVEL: u8, G: DerefMut> DerefMut for OrderedGuard<LEVEL, G> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
impl<const LEVEL: u8, G> Drop for OrderedGuard<LEVEL, G> {
    fn drop(&mut self) {
        let _ = HELD_LEVELS.try_with(|c| {
            let Ok(mut held) = c.try_borrow_mut() else {
                return;
            };
            if let Some(pos) = held.iter().rposition(|&l| l == LEVEL) {
                held.remove(pos);
            }
        });
    }
}

#[derive(Debug)]
pub struct OrderedMutex<const LEVEL: u8, T>(Mutex<T>);
impl<const LEVEL: u8, T> OrderedMutex<LEVEL, T> {
    #[must_use]
    pub const fn new(value: T) -> Self {
        const { assert!(matches!(LEVEL, 1..=5), "lock level must be 1..=5") }
        Self(Mutex::new(value))
    }
    pub fn lock(&self) -> Res<OrderedMutexGuard<'_, LEVEL, T>> {
        acquire(|| self.0.lock().map_err(TryLockError::Poisoned))
    }
    pub fn try_lock(&self) -> Res<OrderedMutexGuard<'_, LEVEL, T>> {
        acquire(|| self.0.try_lock())
    }
    pub fn lock_after<const P: u8>(
        &self,
        _: &LockToken<P>,
    ) -> Res<OrderedMutexGuard<'_, LEVEL, T>> {
        AssertAscending::<P, LEVEL>::verify();
        self.lock()
    }
}

#[derive(Debug)]
pub struct OrderedRwLock<const LEVEL: u8, T>(RwLock<T>);
impl<const LEVEL: u8, T> OrderedRwLock<LEVEL, T> {
    #[must_use]
    pub const fn new(value: T) -> Self {
        const { assert!(matches!(LEVEL, 1..=5), "lock level must be 1..=5") }
        Self(RwLock::new(value))
    }
    pub fn read(&self) -> Res<OrderedRwLockReadGuard<'_, LEVEL, T>> {
        acquire(|| self.0.read().map_err(TryLockError::Poisoned))
    }
    pub fn write(&self) -> Res<OrderedRwLockWriteGuard<'_, LEVEL, T>> {
        acquire(|| self.0.write().map_err(TryLockError::Poisoned))
    }
    pub fn read_after<const P: u8>(
        &self,
        _: &LockToken<P>,
    ) -> Res<OrderedRwLockReadGuard<'_, LEVEL, T>> {
        AssertAscending::<P, LEVEL>::verify();
        self.read()
    }
    pub fn write_after<const P: u8>(
        &self,
        _: &LockToken<P>,
    ) -> Res<OrderedRwLockWriteGuard<'_, LEVEL, T>> {
        AssertAscending::<P, LEVEL>::verify();
        self.write()
    }
}
