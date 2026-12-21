//! CombatFramePipeline 的帧阶段。系统和敌人顺序在装配时固定，计时倍率按执行时刻读取。
pub const FPS: f64 = 30.;
pub const INTERVAL: f64 = 1. / FPS;

/// 起始帧可能落在准备期，经过的战斗时间由帧号直接换算。
#[derive(Clone, Copy, Default)]
pub struct Clock {
    pub frame: f64,
}
impl Clock {
    pub fn time(self) -> f64 {
        self.frame / FPS
    }
    pub fn advance(&mut self) {
        self.frame += 1.;
    }
}

pub enum Inputs<Id, C> {
    Live { control: C, skill: C, events: C },
    Continuation { queue: Id, phase: Id },
}

#[derive(Clone, Copy)]
pub enum Global<C> {
    Fixed(C),
    Scaled(C),
}

#[derive(Clone, Copy)]
pub enum Buffs<Id, C> {
    Container(Id),
    Call {
        advance: Global<C>,
        recycle: Option<C>,
    },
}

pub struct Center<Id> {
    pub operator: Id,
    pub ability: Id,
    pub state: Id,
    pub center: Id,
}

pub struct Enemy<Id, C> {
    pub life: Option<Id>,
    pub owner: Id,
    pub knock_down: Option<C>,
    pub buffs: Buffs<Id, C>,
    pub vitals: Option<Global<C>>,
}

pub struct Plan<Id, C, Operator> {
    pub clock: Id,
    pub assembly: Id,
    pub update_lives: bool,
    pub archery_registrations: Id,
    pub dilation: Option<Id>,
    pub control: C,
    pub enemies: Box<[Enemy<Id, C>]>,
    pub resources: Id,
    pub global_buffs: Id,
    pub entities: Id,
    pub projectiles: Id,
    pub combo_windows: Id,
    pub dash: Id,
    pub centers: Box<[Center<Id>]>,
    pub operators: Box<[Operator]>,
    pub frame_end: Option<C>,
}

/// 实例将在这些入口重入。不能跨阶段缓存当前时间倍率或敌人存活状态。
pub trait Systems<Id, C> {
    type Error;
    type Admission;
    type Operator;
    fn clock(&self, id: Id) -> Result<(), Self::Error>;
    fn callback(&self, call: C) -> Result<(), Self::Error>;
    fn continue_groups(&self, queue: Id, phase: Id) -> Result<(), Self::Error>;
    fn advance(&self, call: C, delta: f64) -> Result<(), Self::Error>;
    fn enemy_life(&self, assembly: Id) -> Result<(), Self::Error>;
    fn archery(&self, assembly: Id, registrations: Id) -> Result<(), Self::Error>;
    fn alive(&self, life: Id) -> Result<bool, Self::Error>;
    fn resources(&self, id: Id, delta: f64) -> Result<(), Self::Error>;
    fn global_buffs(&self, id: Id, delta: f64) -> Result<(), Self::Error>;
    fn combo_windows(&self, id: Id, delta: f64) -> Result<(), Self::Error>;
    fn dash(&self, id: Id, frames: f64) -> Result<(), Self::Error>;
    fn center(&self, center: &Center<Id>, frames: f64) -> Result<(), Self::Error>;
    fn dilate(&self, id: Id) -> Result<(), Self::Error>;
    fn global_scale(&self, id: Id) -> Result<f64, Self::Error>;
    fn entity_scale(&self, id: Id, enemy: Id) -> Result<f64, Self::Error>;
    fn enemy_buffs(&self, call: C, id: Id, enemy: Id) -> Result<(), Self::Error>;
    fn entities(&self, id: Id) -> Result<(), Self::Error>;
    fn projectiles(&self, id: Id) -> Result<Self::Admission, Self::Error>;
    fn recycle(&self, buffs: Buffs<Id, C>) -> Result<(), Self::Error>;
    fn operator(&self, operator: &Self::Operator, dilation: Option<Id>) -> Result<(), Self::Error>;
    fn tick_container(&self, id: Id, clock: Option<Id>, enemy: Id) -> Result<(), Self::Error>;
    fn projectile_abilities(&self, id: Id, admitted: Self::Admission) -> Result<(), Self::Error>;
}

impl<Id: Copy, C: Copy, Operator> Plan<Id, C, Operator> {
    fn scale<H: Systems<Id, C>>(&self, h: &H) -> Result<f64, H::Error> {
        self.dilation.map_or(Ok(1.), |id| h.global_scale(id))
    }
    fn local<H: Systems<Id, C>>(&self, h: &H, entity: Id) -> Result<f64, H::Error> {
        self.dilation
            .map_or(Ok(1.), |id| h.entity_scale(id, entity))
    }

    pub fn advance<H: Systems<Id, C, Operator = Operator>>(
        &self,
        h: &H,
        inputs: Option<&Inputs<Id, C>>,
    ) -> Result<(), H::Error> {
        h.clock(self.clock)?;
        if self.update_lives {
            h.enemy_life(self.assembly)?;
        }
        h.archery(self.assembly, self.archery_registrations)?;
        if let Some(clock) = self.dilation {
            h.dilate(clock)?;
        }
        if let Some(Inputs::Live { control, .. }) = inputs {
            h.callback(*control)?;
        }

        // 所有敌人的倒地先于任一敌人的 Buff。
        for e in self.enemies.iter() {
            if let Some(knock_down) = e.knock_down {
                h.advance(knock_down, INTERVAL * self.local(h, e.owner)?)?;
            }
        }
        h.resources(self.resources, INTERVAL * self.scale(h)?)?;
        h.global_buffs(self.global_buffs, INTERVAL * self.scale(h)?)?;
        h.entities(self.entities)?;
        // 此后新创建的投射物下一帧才能推进能力阶段。
        let admitted = h.projectiles(self.projectiles)?;
        for e in self.enemies.iter() {
            match (&e.buffs, self.dilation) {
                (Buffs::Container(id), clock) => h.tick_container(*id, clock, e.owner)?,
                (
                    Buffs::Call {
                        advance: Global::Scaled(call),
                        ..
                    },
                    Some(clock),
                ) => h.enemy_buffs(*call, clock, e.owner)?,
                (
                    Buffs::Call {
                        advance: Global::Fixed(call),
                        ..
                    },
                    _,
                ) => h.callback(*call)?,
                _ => unreachable!("scaled buff without a clock"),
            }
        }
        for e in self.enemies.iter() {
            if let Some(vitals) = e.vitals {
                if let Some(life) = e.life {
                    if !h.alive(life)? {
                        continue;
                    }
                }
                match vitals {
                    Global::Fixed(call) => h.callback(call)?,
                    Global::Scaled(call) => h.advance(call, INTERVAL * self.scale(h)?)?,
                }
            }
        }
        for e in self.enemies.iter() {
            h.recycle(e.buffs)?;
        }

        h.combo_windows(self.combo_windows, INTERVAL * self.scale(h)?)?;
        h.dash(self.dash, self.scale(h)?)?;
        for center in &self.centers {
            h.center(center, self.local(h, center.operator)?)?;
        }
        match inputs {
            Some(Inputs::Live { skill, .. }) => h.callback(*skill)?,
            Some(Inputs::Continuation { queue, phase }) => h.continue_groups(*queue, *phase)?,
            None => {}
        }
        for operator in self.operators.iter() {
            h.operator(operator, self.dilation)?;
        }
        h.projectile_abilities(self.projectiles, admitted)?;
        if let Some(Inputs::Live { events, .. }) = inputs {
            h.callback(*events)?;
        }
        if let Some(end) = self.frame_end {
            h.callback(end)?;
        }
        Ok(())
    }
}
