//! 对应 ActionGraphExecution 的序列循环。内联子图与根序列共用实时准入条件。
use super::action_step::{self, Phase, ResetReason, Status, StepHost};

/// 同一个处理器可以同时负责动作和条件。具体 kind 的归属由两张原始路由表生成。
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Domain {
    AbilityEntities,
    Archery,
    Blackboard,
    Buffs,
    ComboWindows,
    Control,
    Cooldowns,
    CountShieldUi,
    CustomEvents,
    Damage,
    EnemyRank,
    EnemySuperArmor,
    EntityTags,
    Events,
    GlobalBuffs,
    HideUi,
    Infliction,
    KnockDown,
    PassiveUi,
    Recovery,
    Resources,
    SkillCastInheritance,
    SkillCasts,
    SkillSlots,
    Targets,
    TimedMarkers,
    TimeDilation,
    Vitals,
    Unknown,
}

impl Domain {
    pub const COUNT: usize = Self::Unknown as usize;
}

/// 光环退出按进入顺序的逆序处理。施加或移除 Buff 都可能同步结束光环。
pub trait Aura {
    type Error;
    type Targets: Copy;
    type Target: Copy;
    type Reason: Copy;

    fn active(&self) -> Result<bool, Self::Error>;
    fn change_active(&self, active: bool) -> Result<(), Self::Error>;
    fn set_active(&self, active: bool) -> Result<(), Self::Error>;
    fn clear_counts(&self) -> Result<(), Self::Error>;
    fn targets(&self, opening: bool) -> Result<Self::Targets, Self::Error>;
    fn target(&self, targets: Self::Targets, index: usize) -> Option<Self::Target>;
    fn influence_count(&self) -> usize;
    fn removed(&self, index: usize, targets: Self::Targets) -> Result<bool, Self::Error>;
    fn enter(&self, target: Self::Target) -> Result<(), Self::Error>;
    fn leave(&self, index: usize) -> Result<(), Self::Error>;
    fn close(&self, reset: Option<Self::Reason>) -> Result<(), Self::Error>;
}

pub fn aura<A: Aura>(state: &A, phase: Phase, reason: A::Reason) -> Result<(), A::Error> {
    let opening = match phase {
        Phase::Execute => {
            state.clear_counts()?;
            let opening = !state.active()?;
            if opening {
                state.change_active(true)?;
            }
            state.set_active(true)?;
            opening
        }
        Phase::Tick => false,
        Phase::Reset | Phase::End => {
            if state.active()? {
                state.change_active(false)?;
            }
            state.set_active(false)?;
            if phase == Phase::End {
                for index in (0..state.influence_count()).rev() {
                    state.leave(index)?;
                }
            }
            return state.close((phase == Phase::Reset).then_some(reason));
        }
        Phase::Instant => unreachable!(),
    };
    if !state.active()? {
        return Ok(());
    }
    let targets = state.targets(opening)?;
    for index in (0..state.influence_count()).rev() {
        if state.removed(index, targets)? {
            state.leave(index)?;
        }
    }
    let mut index = 0;
    while let Some(target) = state.target(targets, index) {
        if !state.active()? {
            break;
        }
        state.enter(target)?;
        index += 1;
    }
    Ok(())
}

/// 绑定只存在于运行实例。恢复进度时，从程序和已保存的节点数据重新绑定。
pub trait Binding: StepHost {
    fn inline_only(&self) -> bool;
    fn has_inline(&self) -> bool;
}

/// 每次只取得一个节点，执行或重置时才沿 next 扩展程序前缀。
/// 绑定、执行和关闭都可以重入当前图，不能在回调期间借用节点数组。
pub trait Sequence: Sized {
    type Error;
    type Node: Binding<Error = Self::Error>;

    fn idle_after_tick(&self) -> bool;
    fn set_idle_after_tick(&self, idle: bool);
    fn closed(&self) -> Result<bool, Self::Error>;
    fn set_closed(&self, closed: bool) -> Result<(), Self::Error>;
    fn node(&self, index: usize, create: bool) -> Result<Option<Self::Node>, Self::Error>;
    fn inline(&self, node: &Self::Node, create: bool) -> Result<Option<Self>, Self::Error>;
}

pub fn run<S: Sequence>(
    sequence: &S,
    phase: Phase,
    delta: f64,
    reason: Option<ResetReason>,
) -> Result<bool, S::Error> {
    let mut idle = phase == Phase::Tick;
    if idle && sequence.idle_after_tick() {
        return Ok(true);
    }
    if !idle {
        sequence.set_idle_after_tick(false);
    }
    let executing = matches!(phase, Phase::Execute | Phase::Instant);
    let create = executing || phase == Phase::Reset;
    for index in 0.. {
        if executing && sequence.closed()? {
            break;
        }
        let Some(node) = sequence.node(index, create)? else {
            break;
        };
        if !node.inline_only() && !action_step::advance(&node, phase, delta, reason)? {
            return Ok(false);
        }
        // 只有首次 Tick 已推进且没有持续动作、内联图或等待放行的节点时才可休眠。
        if idle
            && (node.has_tick()?
                || node.has_inline()
                || node.inspect(|s| s.status == Status::Started))
        {
            idle = false;
        }
        if node.has_inline() {
            // 当前动作可能在同步通知中关闭根序列或当前子图。
            if executing && sequence.closed()? {
                break;
            }
            if let Some(child) = sequence.inline(&node, create)? {
                if !run(&child, phase, delta, reason)? {
                    return Ok(false);
                }
            }
        }
    }
    sequence.set_idle_after_tick(idle);
    Ok(true)
}

pub fn reset<S: Sequence>(sequence: &S, reason: Option<ResetReason>) -> Result<(), S::Error> {
    sequence.set_closed(false)?;
    run(sequence, Phase::Reset, 0.0, reason)?;
    sequence.set_closed(false)
}

pub fn end<S: Sequence>(sequence: &S) -> Result<(), S::Error> {
    sequence.set_closed(true)?;
    run(sequence, Phase::End, 0.0, None)?;
    Ok(())
}

#[derive(Clone, Copy)]
pub enum Condition<T> {
    Check(T),
    Any(T),
    Invert,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BranchKind {
    Conditional,
    IfElse,
    Switch,
    Physics,
}

/// 分支端口与常量只在读图时解析。选中的序号及各端口的进度由实例各自保存。
pub struct BranchPlan<T> {
    pub kind: BranchKind,
    pub input: T,
    pub always_next: bool,
    pub outputs: Box<[BranchOutput<T>]>,
}

pub struct BranchOutput<T> {
    pub value: T,
    pub entry: T,
}

/// 选择由动作状态持有。检查条件、应用效果以及执行分支均可能重入父图。
pub trait Branch {
    type Error;
    fn kind(&self) -> BranchKind;
    fn count(&self) -> usize;
    fn active(&self) -> Result<Option<usize>, Self::Error>;
    fn select(&self, branch: Option<usize>) -> Result<(), Self::Error>;
    fn test(&self) -> Result<bool, Self::Error>;
    fn choice(&self) -> Result<f32, Self::Error>;
    fn option(&self, index: usize) -> Result<f32, Self::Error>;
    fn always_next(&self) -> Result<bool, Self::Error>;
    fn reset_condition(&self) -> Result<(), Self::Error>;
    fn apply(&self, index: usize, phase: Phase) -> Result<bool, Self::Error>;
    fn end_bound(&self) -> Result<(), Self::Error>;
}

pub fn branch<B: Branch>(branch: &B, phase: Phase) -> Result<bool, B::Error> {
    use BranchKind::*;
    let kind = branch.kind();
    match phase {
        Phase::Execute | Phase::Instant => {
            match kind {
                Physics => {
                    let index = if branch.test()? { 0 } else { 1 };
                    branch.select(Some(index))?;
                    branch.apply(index, Phase::Execute)?;
                    // 命中和未命中都执行回调，不传播查询或子图的返回值。
                    return Ok(true);
                }
                Switch => {
                    branch.select(None)?;
                    let choice = branch.choice()?;
                    for index in 0..branch.count() {
                        if (branch.option(index)? - choice).abs() <= 1e-5_f32 {
                            branch.select(Some(index))?;
                            break;
                        }
                    }
                }
                Conditional | IfElse => {
                    // 同步通知结束前仍然允许观察原分支。
                    let next = if branch.test()? {
                        Some(0)
                    } else {
                        (branch.count() == 2).then_some(1)
                    };
                    branch.select(next)?;
                }
            }
            let result = match branch.active()? {
                Some(index) => branch.apply(index, Phase::Execute)?,
                None => false,
            };
            return Ok(branch.always_next()? || result);
        }
        Phase::Reset => {
            if matches!(kind, IfElse | Conditional) {
                branch.reset_condition()?;
            }
            // 未选分支也可能需要准备攻击快照。Switch 保留选择直至下次执行。
            for index in 0..branch.count() {
                branch.apply(index, phase)?;
            }
            if kind != Switch {
                branch.select(None)?;
            }
        }
        Phase::Tick | Phase::End => match kind {
            Physics if phase == Phase::End => branch.end_bound()?,
            Physics => (),
            IfElse => {
                branch.apply(0, phase)?;
                branch.apply(1, phase)?;
            }
            Conditional | Switch => {
                if let Some(index) = branch.active()? {
                    branch.apply(index, phase)?;
                }
            }
        },
    }
    Ok(true)
}

/// 含延迟输入的 Once 在进入回调前占用执行资格，并传播本次回调结果。
pub fn once<E>(
    delayed: bool,
    executed: bool,
    mark: impl FnOnce() -> Result<(), E>,
    run: impl FnOnce() -> Result<bool, E>,
) -> Result<bool, E> {
    if executed {
        return Ok(!delayed);
    }
    if delayed {
        mark()?;
        return run();
    }
    run()?;
    mark()?;
    Ok(true)
}

/// 重复与引导共用计时字段。轮次写回必须早于对应回调，回调可能同步清空它。
pub trait ScanClock {
    type Error;
    fn timer(&self) -> Result<f64, Self::Error>;
    fn set_timer(&self, time: f64) -> Result<(), Self::Error>;
    fn frame(&self) -> Result<f64, Self::Error>;
    fn set_frame(&self, frame: f64) -> Result<(), Self::Error>;
    fn count(&self) -> Result<f64, Self::Error>;
    fn set_count(&self, count: f64) -> Result<(), Self::Error>;
    fn advance(&self, delta: f64) -> Result<f64, Self::Error> {
        let time = (self.timer()? + delta as f32 as f64) as f32 as f64;
        self.set_timer(time)?;
        Ok(time)
    }
    fn next(&self) -> Result<f64, Self::Error> {
        let scan = self.count()? + 1.0;
        self.set_count(scan)?;
        Ok(scan)
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum RepeatMode {
    Plain,
    Tick,
    Execute,
    TickV2,
}
pub struct Repeat {
    pub mode: RepeatMode,
    pub persistent: bool,
    pub each_frame: bool,
    pub interval: f64,
    pub total: f64,
    pub duration: f64,
}

impl Repeat {
    pub fn tick<C: ScanClock>(
        &self,
        clock: &C,
        delta: f64,
        frame: f64,
        mut run: impl FnMut() -> Result<(), C::Error>,
    ) -> Result<(), C::Error> {
        if self.mode == RepeatMode::Plain {
            return run();
        }
        let time = clock.advance(delta)?;
        if self.mode != RepeatMode::TickV2 {
            if self.each_frame || time >= (clock.count()? * self.interval) as f32 as f64 {
                clock.next()?;
                run()?;
            }
            return Ok(());
        }
        let previous = clock.frame()?;
        let rounds = if !self.each_frame || previous < 0.0 {
            1.0
        } else {
            (frame - previous).max(0.0)
        };
        clock.set_frame(frame)?;
        let mut i = 0.0;
        while i < rounds {
            let count = clock.count()?;
            if self.total > 0.0 && count >= self.total {
                break;
            }
            if !self.each_frame
                && clock.timer()? < (count * self.interval as f32 as f64) as f32 as f64
            {
                break;
            }
            let scan = clock.next()?;
            run()?;
            if clock.count()? != scan {
                break;
            }
            i += 1.0;
        }
        Ok(())
    }

    pub fn finish<C: ScanClock>(
        &self,
        clock: &C,
        mut run: impl FnMut() -> Result<(), C::Error>,
    ) -> Result<(), C::Error> {
        if self.total > 0.0 && self.duration > 0.0 && clock.timer()? >= self.duration as f32 as f64
        {
            while clock.count()? < self.total {
                clock.next()?;
                run()?;
            }
        }
        Ok(())
    }
}

pub struct Channel {
    pub catch_up: bool,
    pub each_frame: bool,
    pub interval: f32,
    pub max_per_target: f64,
    pub target_interval: f32,
}
impl Channel {
    pub fn allows(&self, count: f64, previous: f64, now: f64) -> bool {
        if self.max_per_target >= 0.0 && count >= self.max_per_target {
            return false;
        }
        count <= 0.0 || (now - previous) as f32 > self.target_interval
    }

    pub fn tick<C: ScanClock>(
        &self,
        clock: &C,
        delta: f64,
        frame: f64,
        mut scan: impl FnMut(f64, f64) -> Result<bool, C::Error>,
    ) -> Result<(), C::Error> {
        let time = clock.advance(delta)?;
        let due =
            || -> Result<f64, C::Error> { Ok((clock.count()? as f32 * self.interval) as f64) };
        if self.catch_up && !self.each_frame && self.interval >= 0.03299_f32 {
            loop {
                let at = due()?;
                if !(clock.timer()? >= at) || !scan(clock.next()?, at)? {
                    break;
                }
            }
            return Ok(());
        }
        let previous = clock.frame()?;
        clock.set_frame(frame)?;
        if !self.catch_up {
            if !(self.each_frame && previous != frame) && time < due()? {
                return Ok(());
            }
            scan(clock.next()?, time)?;
            return Ok(());
        }
        if previous == frame {
            return Ok(());
        }
        let count = if previous < 0.0 {
            1.0
        } else {
            frame - previous
        };
        if count <= 0.0 {
            return Ok(());
        }
        let interval = (delta as f32 as f64 / count) as f32;
        let mut remaining = count - 1.0;
        while remaining >= 0.0 {
            let at = (clock.timer()? - (remaining as f32 * interval) as f64) as f32 as f64;
            if !scan(clock.next()?, at)? {
                break;
            }
            remaining -= 1.0;
        }
        Ok(())
    }
}
