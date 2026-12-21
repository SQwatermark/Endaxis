//! 对应 projectileScheduleExecution.ts 和 projectileLifecycleExecution.ts。
//! 回调执行前提交游标。回调可同步结束投射物或再次进入时间表，所以只持有当前一次读取的值。

use super::frame::FPS as FRAMES_PER_SECOND;

/// 回调及时间表在发射或恢复时装配。进度只保存在原始 schedule 中，
/// 因而回调重入以及切面恢复都从已提交的 nextTriggerIndices 继续。
pub enum Host<V, C> {
    Actions {
        clock: V,
        callbacks: Box<[V]>,
        hit: V,
        queries: V,
    },
    External {
        clock: C,
        invoke: Option<C>,
        advance: Option<C>,
        reset: C,
    },
}

pub struct Binding<V, C> {
    pub runtime_id: V,
    pub state: V,
    pub cursors: V,
    pub host: Host<V, C>,
    pub released: Option<C>,
    pub schedule: Schedule,
}

impl<V: Copy, C: Copy> Binding<V, C> {
    pub fn trace<F: FnMut(V)>(&self, mut visit: F, callback: impl Fn(C, &mut F)) {
        visit(self.runtime_id);
        visit(self.state);
        visit(self.cursors);
        match self.host {
            Host::Actions {
                clock,
                ref callbacks,
                hit,
                queries,
            } => {
                for &runtime in callbacks.iter() {
                    visit(runtime);
                }
                for id in [clock, hit, queries] {
                    visit(id);
                }
            }
            Host::External {
                clock,
                invoke,
                advance,
                reset,
            } => {
                for entry in [Some(clock), invoke, advance, Some(reset)]
                    .into_iter()
                    .flatten()
                {
                    callback(entry, &mut visit);
                }
            }
        }
        if let Some(release) = self.released {
            callback(release, &mut visit);
        }
    }
}

pub struct Schedule {
    pub end: f64,
    pub times: Vec<Vec<f64>>,
}

impl Schedule {
    pub fn due(&self, elapsed: f64, cursor: impl Fn(usize) -> usize) -> Option<usize> {
        let mut selected = None;
        let mut earliest = f64::INFINITY;
        for (i, frames) in self.times.iter().enumerate() {
            if let Some(&frame) = frames.get(cursor(i)) {
                if frame <= elapsed && frame < earliest {
                    earliest = frame;
                    selected = Some(i);
                }
            }
        }
        selected
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Active,
    Finished,
    Marked,
    Reset,
}

pub fn launch_times(end_frame: f64, delay: f64) -> Result<(f64, f64), &'static str> {
    let finish = (end_frame / FRAMES_PER_SECOND) as f32;
    let recycle = delay as f32;
    if !finish.is_finite() || finish < 0.0 {
        return Err("projectile finish delay must be positive and finite");
    }
    if !recycle.is_finite() || delay < 0.0 {
        return Err("projectile recycle delay must be non-negative and finite");
    }
    Ok((finish as f64, recycle as f64))
}

pub trait Timeline {
    type Error;
    fn elapsed(&self) -> Result<f64, Self::Error>;
    fn set_elapsed(&self, elapsed: f64) -> Result<(), Self::Error>;
    fn active(&self) -> Result<bool, Self::Error>;
    fn due(&self, elapsed: f64) -> Result<Option<usize>, Self::Error>;
    fn consume(&self, index: usize) -> Result<(), Self::Error>;
    fn invoke(&self, index: usize) -> Result<(), Self::Error>;
}

pub fn advance_schedule<T: Timeline>(timeline: &T, delta: f64) -> Result<(), T::Error> {
    timeline.set_elapsed(timeline.elapsed()? + delta * FRAMES_PER_SECOND)?;
    while timeline.active()? {
        let elapsed = timeline.elapsed()?;
        // 同帧取声明靠前的回调；一次推进可以跨越同一回调的多个触发帧。
        let Some(index) = timeline.due(elapsed)? else {
            break;
        };
        timeline.consume(index)?;
        timeline.invoke(index)?;
    }
    Ok(())
}

pub trait Lifetime {
    type Error;
    fn phase(&self) -> Result<Phase, Self::Error>;
    fn delta(&self) -> Result<Option<f64>, Self::Error>;
    fn invalid_delta(&self) -> Self::Error;
    fn run_schedule(&self, delta: f64) -> Result<bool, Self::Error>;
    fn finish(&self) -> Result<(), Self::Error>;
    fn remaining(&self) -> Result<f64, Self::Error>;
    fn set_remaining(&self, remaining: f64) -> Result<(), Self::Error>;
    fn mark(&self) -> Result<(), Self::Error>;
    fn before_reset(&self) -> Result<(), Self::Error>;
    fn reset(&self) -> Result<(), Self::Error>;
    fn notify(&self) -> Result<(), Self::Error>;
    fn release(&self) -> Result<(), Self::Error>;
}

pub fn advance<T: Lifetime>(instance: &T) -> Result<(), T::Error> {
    if instance.phase()? == Phase::Reset {
        return Ok(());
    }
    let Some(delta) = instance.delta()? else {
        return Ok(());
    };
    // 投射物时钟只有帧间隔和回收倒计时用单精度，累计帧数始终保留双精度。
    let native_delta = delta as f32 as f64;
    if !native_delta.is_finite() || delta < 0.0 {
        return Err(instance.invalid_delta());
    }
    match instance.phase()? {
        Phase::Active => {
            if instance.run_schedule(native_delta)? && instance.phase()? == Phase::Active {
                instance.finish()?;
            }
        }
        Phase::Finished => {
            let remaining = ((instance.remaining()? - native_delta) as f32).max(0.0);
            instance.set_remaining(remaining as f64)?;
            if remaining == 0.0 {
                instance.mark()?;
            }
        }
        Phase::Marked => {
            // 通知前进入 reset，来源与 Buff 保留到通知结束。即使通知失败仍需解除全部关系。
            instance.before_reset()?;
            instance.reset()?;
            let result = instance.notify();
            instance.release()?;
            result?;
        }
        Phase::Reset => {}
    }
    Ok(())
}
