//! CombatBuffContainer 的同步调度。成员和冷却保留在原容器中，回调返回后重新读取。
use super::lifecycle::LIFETIME_EPSILON;
use std::cmp::Ordering;

#[derive(Clone, Copy, PartialEq)]
pub enum Stacking {
    Stack,
    HighPriority,
    HighPriorityWithMaxStack,
    Unlimited,
    Unique,
    Modify,
    Refresh,
    Extend,
    OverwriteDuration,
    Enhance,
    EnhanceAndRefresh,
    EnhanceAndOverwriteDuration,
    TimedGrowingEnhance,
}

impl Stacking {
    pub fn creates_instance(self) -> bool {
        matches!(
            self,
            Self::Stack | Self::HighPriority | Self::HighPriorityWithMaxStack | Self::Unlimited
        )
    }
    pub fn enhancement(self) -> bool {
        matches!(
            self,
            Self::Enhance
                | Self::EnhanceAndRefresh
                | Self::EnhanceAndOverwriteDuration
                | Self::TimedGrowingEnhance
        )
    }
    pub fn priority(self) -> bool {
        matches!(self, Self::HighPriority | Self::HighPriorityWithMaxStack)
    }
}

#[derive(Clone, Copy)]
pub struct StackCount {
    pub current: f64,
    pub limit: f64,
}

impl StackCount {
    pub fn can_enhance(self) -> bool {
        self.limit <= 0.0 || self.current < self.limit
    }
    pub fn full(self) -> bool {
        self.limit > 0.0 && self.current >= self.limit
    }
}

/// 同一优先级下常驻成员优先，最后以实例编号稳定排序。
pub struct Priority {
    pub value: f64,
    pub duration: Option<f64>,
    pub instance: f64,
}

impl Priority {
    pub fn compare(&self, other: &Self) -> Ordering {
        fn descending(left: f64, right: f64) -> Ordering {
            if (left - right).abs() <= 0.00001 {
                Ordering::Equal
            } else if left > right {
                Ordering::Less
            } else {
                Ordering::Greater
            }
        }
        descending(self.value, other.value)
            .then_with(|| match (self.duration, other.duration) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Less,
                (Some(_), None) => Ordering::Greater,
                (Some(a), Some(b)) => descending(a, b),
            })
            .then_with(|| self.instance.total_cmp(&other.instance))
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Clock {
    Default,
    Global,
    SelfScaled,
    Unknown,
}

#[derive(Clone, Copy)]
pub enum Deltas {
    Uniform(f64),
    Scaled {
        global: f64,
        local: f64,
        combined: f64,
    },
}

impl Deltas {
    /// 对应 resolveBuffTickDelta。global 时钟忽略全局膨胀，仍受自身时间影响。
    pub fn elapsed(self, clock: Clock) -> f64 {
        match self {
            Self::Uniform(value) => value,
            Self::Scaled {
                global,
                local,
                combined,
            } => match clock {
                Clock::Default => global,
                Clock::Global => local,
                Clock::SelfScaled => combined,
                Clock::Unknown => f64::NAN,
            },
        }
    }
}

pub fn active_cooldown(seconds: f64) -> bool {
    seconds > LIFETIME_EPSILON
}

/// 冷却由容器独占，不发布事件。原地压缩以保留忽略冷却时同时登记的多项。
pub fn advance_cooldowns<T>(
    values: &mut Vec<T>,
    delta: f64,
    read: impl Fn(&T) -> f64,
    write: impl Fn(f64) -> T,
) {
    values.retain_mut(|value| {
        let remaining = read(value) - delta;
        if !active_cooldown(remaining) {
            return false;
        }
        *value = write(remaining);
        true
    });
}

pub trait Members {
    type Buff: Copy;
    type Error;

    fn tick_until_callback(
        &self,
        start: usize,
        deltas: Deltas,
    ) -> Result<Option<usize>, Self::Error>;
    fn last_finished(&self, before: usize) -> Option<(usize, Self::Buff)>;
    fn take_recycle_pending(&self) -> bool;
    fn detach(&self, index: usize) -> Result<(), Self::Error>;
    fn recycle(&self, buff: Self::Buff) -> Result<(), Self::Error>;
    fn retry_recycle(&self);
    fn unbind(&self, buff: Self::Buff) -> Result<(), Self::Error>;
}

/// 不预先快照长度。回调新建的 Buff 可能在同一轮被推进。
pub fn tick<M: Members>(members: &M, deltas: Deltas) -> Result<(), M::Error> {
    let mut index = 0;
    while let Some(advanced) = members.tick_until_callback(index, deltas)? {
        index = advanced + 1;
    }
    Ok(())
}

pub fn recycle_finished<M: Members>(members: &M) -> Result<(), M::Error> {
    if !members.take_recycle_pending() {
        return Ok(());
    }
    let mut before = usize::MAX;
    while let Some((index, buff)) = members.last_finished(before) {
        recycle_member(members, index, buff)?;
        before = index;
    }
    Ok(())
}

/// 回调中成员已离开遍历顺序，但按编号仍能找到自身。抛错也必须解除编号绑定。
pub fn recycle_member<M: Members>(
    members: &M,
    index: usize,
    buff: M::Buff,
) -> Result<(), M::Error> {
    members.detach(index)?;
    let result = members.recycle(buff);
    if result.is_err() {
        members.retry_recycle();
    }
    members.unbind(buff)?;
    result
}

pub trait Application {
    type Buff: Copy;
    type Error;
    type Key: Copy;

    fn immune(&self) -> Result<bool, Self::Error>;
    fn stacking_key(&self) -> Result<Self::Key, Self::Error>;
    fn admit_cooldown(&self, key: Self::Key) -> Result<bool, Self::Error>;
    fn before_stack(&self) -> Result<(), Self::Error>;
    fn stack(&self, key: Self::Key) -> Result<Option<Self::Buff>, Self::Error>;
    fn publish_if_new(&self, buff: Self::Buff) -> Result<(), Self::Error>;
    fn after_published(&self, buff: Self::Buff) -> Result<(), Self::Error>;
    fn apply_keywords(&self) -> Result<(), Self::Error>;
}

/// 添加冷却先于容器前置事件。Stack 内的 Start/Enable 完成后才能登记新实例。
pub fn add<A: Application>(request: &A) -> Result<Option<A::Buff>, A::Error> {
    if request.immune()? {
        return Ok(None);
    }
    let key = request.stacking_key()?;
    if !request.admit_cooldown(key)? {
        return Ok(None);
    }
    request.before_stack()?;
    let Some(buff) = request.stack(key)? else {
        return Ok(None);
    };
    request.publish_if_new(buff)?;
    request.after_published(buff)?;
    request.apply_keywords()?;
    Ok(Some(buff))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[test]
    fn clocks_and_parallel_cooldowns() {
        let deltas = Deltas::Scaled {
            global: 0.25,
            local: 0.5,
            combined: 0.125,
        };
        assert_eq!(deltas.elapsed(Clock::Default), 0.25);
        assert_eq!(deltas.elapsed(Clock::Global), 0.5);
        assert_eq!(deltas.elapsed(Clock::SelfScaled), 0.125);
        let mut values = vec![0.25, 0.5, 0.250001, 0.75];
        advance_cooldowns(&mut values, deltas.elapsed(Clock::Default), |v| *v, |v| v);
        assert_eq!(values, [0.25, 0.5]);
    }

    #[derive(Default)]
    struct List {
        members: RefCell<Vec<usize>>,
        ticks: RefCell<Vec<usize>>,
        unbound: RefCell<Vec<usize>>,
        pending: Cell<bool>,
    }

    impl Members for List {
        type Buff = usize;
        type Error = usize;
        fn tick_until_callback(&self, i: usize, _: Deltas) -> Result<Option<usize>, usize> {
            let Some(id) = self.members.borrow().get(i).copied() else {
                return Ok(None);
            };
            self.ticks.borrow_mut().push(id);
            if id == 1 {
                self.members.borrow_mut().push(3);
            }
            Ok(Some(i))
        }
        fn last_finished(&self, before: usize) -> Option<(usize, usize)> {
            let items = self.members.borrow();
            let i = before.min(items.len()).checked_sub(1)?;
            Some((i, items[i]))
        }
        fn take_recycle_pending(&self) -> bool {
            self.pending.replace(false)
        }
        fn detach(&self, index: usize) -> Result<(), usize> {
            self.members.borrow_mut().remove(index);
            Ok(())
        }
        fn recycle(&self, id: usize) -> Result<(), usize> {
            assert!(!self.members.borrow().contains(&id));
            assert!(!self.unbound.borrow().contains(&id));
            if id == 2 {
                Err(id)
            } else {
                Ok(())
            }
        }
        fn retry_recycle(&self) {
            self.pending.set(true);
        }
        fn unbind(&self, id: usize) -> Result<(), usize> {
            self.unbound.borrow_mut().push(id);
            Ok(())
        }
    }

    #[test]
    fn live_members_and_reverse_recycle_after_failure() {
        let list = List::default();
        list.members.borrow_mut().extend([1, 2]);
        tick(&list, Deltas::Uniform(0.)).unwrap();
        assert_eq!(list.ticks.borrow().as_slice(), [1, 2, 3]);
        list.pending.set(true);
        assert_eq!(recycle_finished(&list), Err(2));
        assert_eq!(list.unbound.borrow().as_slice(), [3, 2]);
        recycle_finished(&list).unwrap();
        assert_eq!(list.unbound.borrow().as_slice(), [3, 2, 1]);
        assert!(!list.pending.get());
    }
}
