//! 施放进度由技能实例持有。扣费、时间线和结束通知都可同步调用别的技能，
//! 调用期间不能借用进度，也不能拿调用前的状态决定调用后的行为。
use super::frame::FPS;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Ready,
    Casting,
    Ended,
}

/// 当前施放完成后要清空技能槽，普攻则在记录点交给连段规则选择下一段。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CastUpdate {
    Clear,
    Keep,
    CheckCombo,
}

impl CastUpdate {
    pub fn at(phase: Phase, passed: f64, record_frame: Option<f64>) -> Self {
        if phase != Phase::Casting {
            Self::Clear
        } else if record_frame.is_some_and(|frame| passed + 0.0003 >= frame) {
            Self::CheckCombo
        } else {
            Self::Keep
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Frame(pub Option<f64>);

/// 在装配技能时从执行程序取得的常量。与每次施放重置的状态分开。
#[derive(Clone, Copy, Debug, Default)]
pub struct Timing {
    pub duration: Option<f64>,
    pub cost: Option<f64>,
    pub exclusive: Option<f64>,
    pub advances_cooldown: bool,
}

impl Timing {
    pub fn can_interrupt(self, passed: f64, marked: bool) -> bool {
        marked || self.exclusive.is_some_and(|limit| passed > limit + 0.0003)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Execution<Id> {
    pub next_input_registration_id: f64,
    pub allowed_next_skill_packs: Id,
    pub basic_attack_mappings: Id,
    pub has_output_damage_battle: bool,
    pub target_context: Id,
    pub prepared: Id,
    pub attached_buffs: Id,
    pub phase: Phase,
    pub passed_frames: f64,
    pub cast_start_frame: Frame,
    pub applied_cost: bool,
    pub attempted_cost: bool,
    pub non_returned_sp_cost: f64,
    pub skill_cast_id: f64,
    pub inherited_skill_cast_info: Id,
    pub input_targets: Id,
    pub force_timeline_payment: bool,
    pub preparation_cast: bool,
    pub reached_operable_boundary_frame: Frame,
    pub executed_exclusive_callback: bool,
    pub operable_boundary_candidate_frame: Frame,
    pub operable_boundary_candidate_skill_ids: Id,
}

pub struct Preparation<Id> {
    pub targets: Id,
    pub skip_cost: bool,
    pub force_timeline_payment: bool,
    pub inherited_cast: Id,
    pub non_returned_sp_cost: f64,
}

impl<Id: Default> Execution<Id> {
    pub fn prepare(&mut self, frame: f64, preparation: Preparation<Id>) {
        self.passed_frames = 0.;
        self.has_output_damage_battle = false;
        self.input_targets = preparation.targets;
        self.cast_start_frame = Frame(Some(frame));
        self.applied_cost = preparation.skip_cost;
        self.attempted_cost = self.applied_cost;
        self.force_timeline_payment = preparation.force_timeline_payment;
        self.preparation_cast = frame < 0.;
        self.reached_operable_boundary_frame = Frame(None);
        self.executed_exclusive_callback = false;
        self.operable_boundary_candidate_frame = Frame(None);
        self.inherited_skill_cast_info = preparation.inherited_cast;
        self.non_returned_sp_cost = preparation.non_returned_sp_cost;
    }

    pub fn start(&mut self, cast_id: f64) -> bool {
        self.skill_cast_id = cast_id;
        self.prepared = Id::default();
        if cast_id <= 0. || cast_id > 9007199254740991. || cast_id.fract() != 0. {
            return false;
        }
        self.phase = Phase::Casting;
        true
    }

    fn take_payment(&mut self, cost_frame: Option<f64>) -> bool {
        if self.attempted_cost || !cost_frame.is_some_and(|at| self.passed_frames >= at) {
            return false;
        }
        self.attempted_cost = true;
        true
    }
}

pub trait Host {
    type Error;
    type Id: Default;
    type Ending;
    fn update<T>(&self, f: impl FnOnce(&mut Execution<Self::Id>) -> T) -> T;
    fn advance_cooldown(&self, frames: f64) -> Result<(), Self::Error>;
    fn cost_frame(&self) -> Result<Option<f64>, Self::Error>;
    fn pay(&self) -> Result<(), Self::Error>;
    fn exclusive(&self) -> Result<(), Self::Error>;
    fn tick_timeline(&self, frame: f64, seconds: f64) -> Result<(), Self::Error>;
    fn complete(&self) -> Result<bool, Self::Error>;
    fn capture(&self) -> Result<Self::Ending, Self::Error>;
    fn end_timeline(&self, frame: f64) -> Result<(), Self::Error>;
    fn finish_attached(&self, snapshot: &Self::Ending) -> Result<(), Self::Error>;
    fn finish_cooldown(&self) -> Result<(), Self::Error>;
    fn publish_end(&self, snapshot: Self::Ending) -> Result<(), Self::Error>;
}

pub fn tick<H: Host>(host: &H, seconds: f64) -> Result<(), H::Error> {
    let cost = host.cost_frame()?;
    if host.update(|state| state.take_payment(cost)) {
        host.pay()?;
    }
    let (at, notify) =
        host.update(|state| (state.passed_frames, !state.executed_exclusive_callback));
    if notify {
        host.exclusive()?;
    }
    host.tick_timeline(at, seconds)
}

pub fn finish<H: Host>(host: &H) -> Result<(), H::Error> {
    if !host.update(|state| state.phase == Phase::Casting) {
        return Ok(());
    }
    let snapshot = host.capture()?;
    host.end_timeline(host.update(|state| state.passed_frames))?;
    host.finish_attached(&snapshot)?;
    host.finish_cooldown()?;
    host.update(|state| state.phase = Phase::Ended);
    host.publish_end(snapshot)
}

pub fn advance<H: Host>(
    host: &H,
    duration: Option<f64>,
    timeline: f64,
    cooldown: Option<f64>,
) -> Result<(), H::Error> {
    if let Some(delta) = cooldown {
        host.advance_cooldown(delta * FPS)?;
    }
    if !host.update(|state| {
        if state.phase != Phase::Casting {
            return false;
        }
        state.passed_frames += timeline * FPS;
        true
    }) {
        return Ok(());
    }
    tick(host, timeline)?;
    if match duration {
        Some(end) => host.update(|state| state.passed_frames >= end),
        None => host.complete()?,
    } {
        finish(host)?;
    }
    Ok(())
}
