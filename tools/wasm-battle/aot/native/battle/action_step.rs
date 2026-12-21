//! 对应 actionSequenceExecution.ts。动作的生命周期与所属图共享，回调可以重入同一动作。

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Pending,
    Started,
    Ticking,
    Ended,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    Execute,
    Instant,
    Reset,
    Tick,
    End,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResetReason {
    Normal,
    AfterInstant,
}

#[derive(Clone, Copy)]
pub struct ActionNode<T> {
    pub id: T,
    pub data: T,
    pub status: Status,
    pub executed: bool,
    pub permitted: bool,
}

pub trait StepHost {
    type Error;
    type Object: Copy;
    fn update<T>(&self, visit: impl FnOnce(&mut ActionNode<Self::Object>) -> T) -> T;
    fn inspect<T>(&self, visit: impl FnOnce(&ActionNode<Self::Object>) -> T) -> T {
        self.update(|node| visit(node))
    }
    fn execution_policy(&self) -> Result<(Self::Object, bool), Self::Error>;
    fn clear_inversion(&self, policy: Self::Object) -> Result<(), Self::Error>;
    fn can_execute(&self) -> Result<bool, Self::Error>;
    fn execute(&self) -> Result<bool, Self::Error>;
    fn reset(&self, reason: Option<ResetReason>) -> Result<(), Self::Error>;
    fn has_tick(&self) -> Result<bool, Self::Error>;
    fn tick(&self, delta: f64) -> Result<(), Self::Error>;
    fn end(&self) -> Result<(), Self::Error>;
}

fn reset<H: StepHost>(host: &H, reason: Option<ResetReason>) -> Result<(), H::Error> {
    host.reset(reason)?;
    host.update(|s| {
        s.status = Status::Pending;
        s.executed = false;
        s.permitted = false;
    });
    Ok(())
}

fn end<H: StepHost>(host: &H) -> Result<(), H::Error> {
    // 先撤销许可，回调同步结束序列时不得重复调用 end。
    if host.update(|s| {
        matches!(s.status, Status::Started | Status::Ticking) && std::mem::take(&mut s.permitted)
    }) {
        host.end()?;
    }
    host.update(|s| s.status = Status::Ended);
    Ok(())
}

fn execute<H: StepHost>(
    host: &H,
    policy: H::Object,
    invert: bool,
    allowed: bool,
) -> Result<bool, H::Error> {
    let mut result = allowed && host.execute()?;
    if invert {
        host.clear_inversion(policy)?;
        result = !result;
    }
    host.update(|s| s.executed = result);
    Ok(result)
}

pub fn advance<H: StepHost>(
    host: &H,
    phase: Phase,
    delta: f64,
    reason: Option<ResetReason>,
) -> Result<bool, H::Error> {
    match phase {
        Phase::Tick => {
            // 首次 Tick 要迁移无回调动作的状态，后续只推进仍需逐帧回调的动作。
            let has_tick = host.has_tick()?;
            if host.inspect(|s| {
                (s.status == Status::Started || (has_tick && s.status == Status::Ticking))
                    && s.executed
                    && s.permitted
            }) && host.can_execute()?
            {
                host.update(|s| s.status = Status::Ticking);
                host.tick(delta)?;
            }
        }
        Phase::Reset => reset(host, reason)?,
        Phase::End => end(host)?,
        Phase::Execute | Phase::Instant => {
            match host.inspect(|s| s.status) {
                Status::Ended => return Ok(true),
                Status::Pending => {}
                _ => return Ok(false),
            }
            let (policy, invert) = host.execution_policy()?;
            let allowed = host.can_execute()?;
            host.update(|s| {
                s.permitted = allowed;
                s.status = Status::Started;
            });
            let result = execute(host, policy, invert, allowed);
            // 即时执行的清理等价于 finally，动作报错时也要执行。
            if phase == Phase::Instant {
                end(host)?;
                reset(host, Some(ResetReason::AfterInstant))?;
            }
            return result;
        }
    }
    Ok(true)
}
