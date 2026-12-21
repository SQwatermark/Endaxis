//! 对应 logicalAbilityEntityExecution.ts 和 LogicalAbilityEntityRuntime.advanceFrame。
//! 实体死亡、等待回收和实际脱离目录是不同阶段，任一技能或 Buff 回调都可能改变它们。

const EPSILON: f64 = 0.00001;

/// 正式装配只保留当前分支的时钟和目录，实体的 Buff 容器可以在任一回调中创建或释放。
#[derive(Clone, Copy)]
pub enum Systems<V, C> {
    Assembly {
        targets: V,
        clock: V,
    },
    Hooks {
        clock: Option<C>,
        tick: Option<C>,
        recycle: Option<C>,
    },
}

pub struct Plan<V, C> {
    pub systems: Systems<V, C>,
    pub released: Option<C>,
}

impl<V: Copy, C: Copy> Plan<V, C> {
    pub fn trace<F: FnMut(V)>(&self, mut visit: F, callback: impl Fn(C, &mut F)) {
        match self.systems {
            Systems::Assembly { targets, clock } => {
                visit(targets);
                visit(clock);
            }
            Systems::Hooks {
                clock,
                tick,
                recycle,
            } => {
                for entry in [clock, tick, recycle].into_iter().flatten() {
                    callback(entry, &mut visit);
                }
            }
        }
        if let Some(release) = self.released {
            callback(release, &mut visit);
        }
    }
}

#[derive(Clone, Copy)]
pub enum Expiry {
    PendingRelease,
    Duration,
}

pub trait Entity {
    type Error;
    fn present(&self) -> bool;
    fn pending(&self) -> Result<bool, Self::Error>;
    fn delta(&self) -> Result<f64, Self::Error>;
    fn invalid_delta(&self, release: bool) -> Self::Error;
    fn release_time(&self) -> Result<(f64, f64), Self::Error>;
    fn set_release_elapsed(&self, seconds: f64) -> Result<(), Self::Error>;
    fn advance_clock(&self, seconds: f64) -> Result<(), Self::Error>;
    fn sweep(&self) -> Result<(), Self::Error>;
    fn remaining(&self) -> Result<Option<f64>, Self::Error>;
    fn set_remaining(&self, seconds: f64) -> Result<(), Self::Error>;
    fn finish(&self, reason: Expiry) -> Result<(), Self::Error>;
    fn tick_buffs(&self) -> Result<(), Self::Error>;
    fn advance_skill_group(&self, delta: f64) -> Result<bool, Self::Error>;
    fn advance_child(&self, index: usize, delta: f64) -> Result<bool, Self::Error>;
    fn recycle_buffs(&self) -> Result<(), Self::Error>;

    fn active(&self) -> Result<bool, Self::Error> {
        Ok(self.present() && !self.pending()?)
    }
}

pub fn advance<T: Entity>(entity: &T) -> Result<(), T::Error> {
    if !entity.present() {
        return Ok(());
    }
    let release = entity.pending()?;
    let delta = entity.delta()?;
    if !delta.is_finite() || delta < 0.0 {
        return Err(entity.invalid_delta(release));
    }
    if release {
        let (elapsed, delay) = entity.release_time()?;
        entity.set_release_elapsed(elapsed + delta)?;
        if elapsed + delta >= delay - EPSILON {
            entity.finish(Expiry::PendingRelease)?;
        }
        return Ok(());
    }

    entity.advance_clock(delta)?;
    // sweep 可能重设剩余时长，必须在它完成后再读取。
    entity.sweep()?;
    let mut expired = false;
    if let Some(remaining) = entity.remaining()? {
        let next = (remaining - delta).max(0.0);
        entity.set_remaining(next)?;
        expired = next == 0.0;
    }
    if !entity.active()? {
        return Ok(());
    }
    if expired {
        return entity.finish(Expiry::Duration);
    }
    entity.tick_buffs()?;
    if !entity.active()? {
        return Ok(());
    }
    if !entity.advance_skill_group(delta)? {
        let mut index = 0;
        while entity.advance_child(index, delta)? {
            if !entity.active()? {
                break;
            }
            index += 1;
        }
    }
    if entity.active()? {
        entity.recycle_buffs()?;
    }
    Ok(())
}
