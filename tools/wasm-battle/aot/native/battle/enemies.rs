//! 对应 EnemyLifecycle。使用方案帧，状态变更先提交再通知。
//! 监听者可能在出生、切入或切出时同步请求死亡，下一次判断必须重新读取状态。

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Unspawned,
    Present,
    Absent,
    Dead,
}

impl Phase {
    pub fn alive(self) -> bool {
        matches!(self, Self::Present | Self::Absent)
    }
}

#[derive(Clone, Copy)]
pub enum Kind {
    Spawn,
    Enter,
    Leave,
    Death,
}

pub struct Transition {
    pub kind: Kind,
    pub frame: f64,
    pub previous: Phase,
    pub current: Phase,
}

pub trait Timeline {
    type Error;
    fn invalid(&self, message: &'static str) -> Self::Error;
    fn last_frame(&self) -> Result<Option<f64>, Self::Error>;
    fn set_frame(&self, frame: f64) -> Result<(), Self::Error>;
    fn spawn(&self) -> Result<f64, Self::Error>;
    fn manual_death(&self) -> Result<Option<f64>, Self::Error>;
    fn set_death(&self, frame: f64) -> Result<(), Self::Error>;
    fn phase(&self) -> Result<Phase, Self::Error>;
    fn set_phase(&self, phase: Phase) -> Result<(), Self::Error>;
    fn next_presence(&self) -> Result<Option<(f64, bool)>, Self::Error>;
    fn consume_presence(&self);
}

fn valid(frame: f64) -> bool {
    frame.abs() <= 9_007_199_254_740_991.0 && frame.fract() == 0.0
}

fn change<T: Timeline>(
    timeline: &T,
    kind: Kind,
    frame: f64,
    current: Phase,
    publish: impl FnOnce(Transition) -> Result<(), T::Error>,
) -> Result<(), T::Error> {
    let previous = timeline.phase()?;
    timeline.set_phase(current)?;
    publish(Transition {
        kind,
        frame,
        previous,
        current,
    })
}

pub fn advance<T: Timeline>(
    timeline: &T,
    frame: f64,
    mut publish: impl FnMut(Transition) -> Result<(), T::Error>,
    request_death: impl FnOnce(f64) -> Result<(), T::Error>,
) -> Result<(), T::Error> {
    if !valid(frame) {
        return Err(timeline.invalid("enemy lifecycle frame must be an integer"));
    }
    if timeline
        .last_frame()?
        .is_some_and(|previous| frame < previous)
    {
        return Err(
            timeline.invalid("enemy lifecycle cannot move backwards without restoring state")
        );
    }
    timeline.set_frame(frame)?;
    if timeline.phase()? == Phase::Dead || frame < timeline.spawn()? {
        return Ok(());
    }
    if timeline.phase()? == Phase::Unspawned {
        change(
            timeline,
            Kind::Spawn,
            timeline.spawn()?,
            Phase::Present,
            &mut publish,
        )?;
    }
    while timeline.phase()?.alive() {
        let Some((at, present)) = timeline.next_presence()? else {
            break;
        };
        if at > frame {
            break;
        }
        // 先到达的死亡输入优先，包括与切入或切出完全同帧的情况。
        if let Some(death) = timeline.manual_death()?.filter(|&death| death <= at) {
            return request_death(death);
        }
        timeline.consume_presence();
        let (kind, current) = if present {
            (Kind::Enter, Phase::Present)
        } else {
            (Kind::Leave, Phase::Absent)
        };
        if timeline.phase()? != current {
            change(timeline, kind, at, current, &mut publish)?;
        }
    }
    if timeline.phase()?.alive() {
        if let Some(death) = timeline.manual_death()?.filter(|&death| death <= frame) {
            request_death(death)?;
        }
    }
    Ok(())
}

pub fn confirm_death<T: Timeline>(
    timeline: &T,
    frame: f64,
    publish: impl FnOnce(Transition) -> Result<(), T::Error>,
) -> Result<bool, T::Error> {
    if !valid(frame) || frame < timeline.spawn()? {
        return Err(timeline.invalid("enemy death frame must not precede its spawn"));
    }
    if !timeline.phase()?.alive() {
        return Ok(false);
    }
    timeline.set_death(frame)?;
    change(timeline, Kind::Death, frame, Phase::Dead, publish)?;
    Ok(true)
}
