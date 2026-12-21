//! 装配后仅持有执行入口及其依赖，切面只复制领域进度。
use super::{
    battle::{
        abilities::Registry,
        frame::{Buffs, Global, Plan},
        timeline::Timeline,
    },
    heap::ValueMap,
    Callback, V,
};
use std::{cell::RefCell, rc::Rc};

/// 正式技能和 Buff 的时间线都直接驱动动作图。外部时间线端口只在装配时解析一次。
pub enum Sequence {
    Graph(V),
    Custom(Box<SequencePorts>),
}

pub struct SequencePorts {
    pub reset: Callback,
    pub execute: Callback,
    pub tick: Callback,
    pub end: Callback,
}

pub enum Notifications {
    Skill(V),
    Other {
        started: Option<Callback>,
        ended: Option<Callback>,
        actions: Box<[V]>,
    },
    None,
}

pub struct TimelinePlan {
    pub timeline: Timeline,
    pub progress: V,
    pub sequences: Box<[Sequence]>,
    pub notifications: Notifications,
}

impl TimelinePlan {
    pub fn trace(&self, mut visit: impl FnMut(V)) {
        visit(self.progress);
        for seq in &self.sequences {
            match seq {
                Sequence::Graph(id) => visit(*id),
                Sequence::Custom(calls) => {
                    for cb in [calls.reset, calls.execute, calls.tick, calls.end] {
                        cb.trace(&mut visit)
                    }
                }
            }
        }
        match &self.notifications {
            Notifications::Skill(id) => visit(*id),
            Notifications::Other {
                started,
                ended,
                actions,
            } => {
                for &item in actions.iter() {
                    visit(item);
                }
                for cb in [*started, *ended].into_iter().flatten() {
                    cb.trace(&mut visit);
                }
            }
            Notifications::None => {}
        }
    }
}

impl Global<Callback> {
    fn trace(self, visit: impl FnMut(V)) {
        let (Self::Fixed(cb) | Self::Scaled(cb)) = self;
        cb.trace(visit)
    }
}

impl Buffs<V, Callback> {
    fn trace(self, mut visit: impl FnMut(V)) {
        match self {
            Self::Container(id) => visit(id),
            Self::Call { advance, recycle } => {
                advance.trace(&mut visit);
                if let Some(cb) = recycle {
                    cb.trace(&mut visit);
                }
            }
        }
    }
}

pub(crate) struct Operator {
    pub id: V,
    pub owner: V,
    pub ability: Rc<AbilityPlan>,
}
pub(crate) type FramePlan = Plan<V, Callback, Operator>;

impl FramePlan {
    pub fn trace(&self, mut visit: impl FnMut(V)) {
        for id in [
            self.clock,
            self.assembly,
            self.archery_registrations,
            self.entities,
            self.projectiles,
            self.resources,
            self.global_buffs,
            self.combo_windows,
            self.dash,
        ] {
            visit(id);
        }
        if let Some(id) = self.dilation {
            visit(id)
        }
        for operator in &self.operators {
            visit(operator.id);
            // owner 持有同一个 AbilityPlan，新增技能时也会登记写入。
            visit(operator.owner)
        }
        for center in &self.centers {
            for id in [center.operator, center.ability, center.state, center.center] {
                visit(id)
            }
        }
        self.control.trace(&mut visit);
        if let Some(cb) = self.frame_end {
            cb.trace(&mut visit)
        }
        for enemy in &self.enemies {
            visit(enemy.owner);
            if let Some(life) = enemy.life {
                visit(life)
            }
            enemy.buffs.trace(&mut visit);
            if let Some(v) = enemy.vitals {
                v.trace(&mut visit)
            }
            if let Some(cb) = enemy.knock_down {
                cb.trace(&mut visit)
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Instance {
    pub owner: V,
    pub execution: V,
    pub timing: super::battle::skills::Timing,
    pub clock: V,
    pub cooldown: V,
}

#[derive(Clone, Copy)]
pub(crate) enum Skill {
    Instance(Instance),
    Other { owner: V, advance: Global<Callback> },
}
impl Skill {
    pub fn owner(self) -> V {
        match self {
            Self::Instance(instance) => instance.owner,
            Self::Other { owner, .. } => owner,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Cooldown {
    Ledger {
        id: V,
        timer: V,
        attribute: Option<Callback>,
        ready: Option<Callback>,
        operator: V,
    },
    Other(Callback),
}

#[derive(Clone, Copy)]
pub(crate) struct Observer {
    pub pending: V,
    pub frame: Callback,
    pub reached: Callback,
}

pub(crate) struct AbilityPlan {
    pub state: V,
    pub slots: V,
    pub instances: V,
    pub groups: Option<ValueMap<usize>>,
    pub skills: Registry<Skill, Cooldown>,
    pub orders: RefCell<ValueMap<usize>>,
    pub deltas: Callback,
    pub buffs: Option<Buffs<V, Callback>>,
    pub observer: Option<Observer>,
    pub changed: Option<Callback>,
    pub actions: Option<Callback>,
}

impl AbilityPlan {
    pub fn trace(&self, mut visit: impl FnMut(V)) {
        visit(self.state);
        visit(self.slots);
        visit(self.instances);
        if let Some(groups) = &self.groups {
            for &key in groups.keys() {
                visit(key);
            }
        }
        for &key in self.orders.borrow().keys() {
            visit(key)
        }
        self.skills.visit_clocks(|clock| match clock {
            Cooldown::Ledger {
                id,
                timer,
                attribute,
                ready,
                operator,
            } => {
                visit(id);
                visit(timer);
                visit(operator);
                for cb in [attribute, ready].into_iter().flatten() {
                    cb.trace(&mut visit);
                }
            }
            Cooldown::Other(cb) => cb.trace(&mut visit),
        });
        self.skills.visit(|skill| match skill {
            Skill::Instance(s) => {
                for id in [s.owner, s.execution, s.clock, s.cooldown] {
                    visit(id);
                }
            }
            Skill::Other { owner, advance } => {
                visit(owner);
                let (Global::Fixed(cb) | Global::Scaled(cb)) = advance;
                cb.trace(&mut visit);
            }
        });
        self.deltas.trace(&mut visit);
        if let Some(buffs) = self.buffs {
            buffs.trace(&mut visit)
        }
        if let Some(o) = self.observer {
            visit(o.pending);
            o.frame.trace(&mut visit);
            o.reached.trace(&mut visit);
        }
        for cb in [self.changed, self.actions].into_iter().flatten() {
            cb.trace(&mut visit);
        }
    }
}
