//! 一个共享冷却对应一组技能实例。登记顺序也是同帧重入时的执行顺序。
use std::cell::RefCell;

/// AbilitySystemState 中的进度随切面复制；技能执行入口与登记顺序在恢复时重建。
#[derive(Default, Clone)]
pub struct State<Id> {
    pub plunging_attack: Option<Id>,
    pub skill_slot_replacements: Id,
    pub next_skill_slot_replacement_id: f64,
    pub player_action_mode_activations: Id,
    pub next_player_action_mode_activation_id: f64,
    pub before_cast_starts: Id,
    pub operable_boundaries: Id,
    pub native_skill_type_by_skill_id: Id,
    pub skill_slot_groups: Id,
    pub active_player_action_mode_by_layer: Id,
    pub player_action_mode_layer_order: Id,
    pub buff_basic_attack_mappings: Id,
    pub next_basic_attack_mapping_id: f64,
    pub mode_mapping_revision: f64,
    pub override_multi_dash_limit: Option<f64>,
    pub movement_gait_action_count: f64,
    pub skill_movement_gait_limit: Option<Id>,
    pub combo_offset_target_skill_key: Option<Id>,
    pub combo_offset_modifier: Option<Id>,
    pub combo_offset_recorded_skill_key: Option<Id>,
    pub current_skill_key: Option<Id>,
    pub post_skill_cast_request: Option<Id>,
}

#[derive(Clone, Copy)]
pub struct Status {
    pub casting: bool,
    pub started: bool,
}

#[derive(Clone, Copy)]
pub struct Deltas {
    pub timeline: f64,
    pub cooldown: f64,
}

struct Entry<S> {
    group: usize,
    skill: S,
}

// 共享计时器独立于施放存在。没有计时器的组只在首个成员激活时入列。
struct Group<C> {
    clock: Option<C>,
    active: Vec<usize>,
}

struct Entries<S, C> {
    slots: Vec<Entry<S>>,
    groups: Vec<Group<C>>,
    scheduled: Vec<usize>,
}

fn insert(ordered: &mut Vec<usize>, index: usize) {
    if let Err(at) = ordered.binary_search(&index) {
        ordered.insert(at, index);
    }
}

pub struct Registry<S, C> {
    shared: bool,
    entries: RefCell<Entries<S, C>>,
}

pub trait Host<S, C> {
    type Error;
    fn status(&self, skill: S) -> Result<Status, Self::Error>;
    fn cooling(&self, skill: S) -> Result<bool, Self::Error>;
    fn advance_clock(&self, clock: C, seconds: f64) -> Result<(), Self::Error>;
    fn advance(&self, skill: S, delta: Deltas) -> Result<(), Self::Error>;
    fn boundary(&self, skill: S) -> Result<(), Self::Error>;
}

impl<S: Copy, C: Copy> Registry<S, C> {
    pub fn new(groups: Option<usize>) -> Self {
        Self {
            shared: groups.is_some(),
            entries: RefCell::new(Entries {
                slots: Vec::new(),
                groups: (0..groups.unwrap_or(1))
                    .map(|_| Group {
                        clock: None,
                        active: Vec::new(),
                    })
                    .collect(),
                scheduled: Vec::new(),
            }),
        }
    }

    pub fn bind_clock(&self, group: usize, clock: C) {
        let mut entries = self.entries.borrow_mut();
        entries.groups[group].clock = Some(clock);
        insert(&mut entries.scheduled, group);
    }

    pub fn register(&self, group: usize, skill: S, active: bool) -> usize {
        let mut entries = self.entries.borrow_mut();
        let order = entries.slots.len();
        entries.slots.push(Entry { group, skill });
        if active {
            entries.groups[group].active.push(order);
            insert(&mut entries.scheduled, group);
        }
        order
    }

    pub fn activate(&self, order: usize) {
        let mut entries = self.entries.borrow_mut();
        let group = entries.slots[order].group;
        let active = &mut entries.groups[group].active;
        let first = active.is_empty();
        insert(active, order);
        if first {
            insert(&mut entries.scheduled, group);
        }
    }

    pub fn visit(&self, mut skill: impl FnMut(S)) {
        let entries = self.entries.borrow();
        for entry in &entries.slots {
            skill(entry.skill);
        }
    }

    pub fn visit_clocks(&self, mut clock: impl FnMut(C)) {
        for value in self
            .entries
            .borrow()
            .groups
            .iter()
            .filter_map(|group| group.clock)
        {
            clock(value);
        }
    }

    fn due(&self, from: usize) -> Option<(usize, Option<C>, bool)> {
        let entries = self.entries.borrow();
        let due = &entries.scheduled;
        let start = if from == 0 {
            0
        } else {
            due.partition_point(|&group| group < from)
        };
        let group = *due.get(start)?;
        let state = &entries.groups[group];
        Some((group, state.clock, !state.active.is_empty()))
    }

    /// 冷却先于本组技能。回调可以使当前组或后面的组第一次有活跃成员。
    pub fn advance_all<H: Host<S, C>>(&self, host: &H, delta: Deltas) -> Result<(), H::Error> {
        let mut from = 0;
        while let Some((group, clock, active)) = self.due(from) {
            if let Some(clock) = clock {
                let seconds = if active && self.started(host, group)? {
                    0.
                } else {
                    delta.cooldown
                };
                host.advance_clock(clock, seconds)?;
            }
            self.advance(host, group, delta)?;
            from = group + 1;
        }
        Ok(())
    }

    fn next(&self, group: usize, from: usize) -> Option<(usize, S)> {
        let entries = self.entries.borrow();
        let active = &entries.groups[group].active;
        let position = if from == 0 {
            0
        } else {
            active.partition_point(|&x| x < from)
        };
        let order = *active.get(position)?;
        Some((order, entries.slots[order].skill))
    }

    pub fn started<H: Host<S, C>>(&self, host: &H, group: usize) -> Result<bool, H::Error> {
        let mut from = 0;
        while let Some((order, skill)) = self.next(group, from) {
            if host.status(skill)?.started {
                return Ok(true);
            }
            from = order + 1;
        }
        Ok(false)
    }

    pub fn advance<H: Host<S, C>>(
        &self,
        host: &H,
        group: usize,
        delta: Deltas,
    ) -> Result<(), H::Error> {
        // 同步回调可以激活任意位置。每次从上次处理的登记号之后取下一个。
        let mut from = 0;
        while let Some((order, skill)) = self.next(group, from) {
            from = order + 1;
            let before = host.status(skill)?;
            if before.casting || (!self.shared && host.cooling(skill)?) {
                host.advance(
                    skill,
                    Deltas {
                        timeline: if before.started { 0. } else { delta.timeline },
                        cooldown: if self.shared || before.started {
                            0.
                        } else {
                            delta.cooldown
                        },
                    },
                )?;
            }
            host.boundary(skill)?;
            let after = host.status(skill)?;
            if !after.casting && !after.started && (self.shared || !host.cooling(skill)?) {
                let mut entries = self.entries.borrow_mut();
                let current = &mut entries.groups[group];
                if let Ok(i) = current.active.binary_search(&order) {
                    current.active.remove(i);
                }
                if current.active.is_empty() && current.clock.is_none() {
                    if let Ok(i) = entries.scheduled.binary_search(&group) {
                        entries.scheduled.remove(i);
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Skills<'a> {
        registry: &'a Registry<usize, usize>,
        history: RefCell<Vec<(usize, f64)>>,
    }
    impl Host<usize, usize> for Skills<'_> {
        type Error = ();
        fn status(&self, skill: usize) -> Result<Status, ()> {
            Ok(Status {
                casting: true,
                started: skill == 2,
            })
        }
        fn cooling(&self, _: usize) -> Result<bool, ()> {
            unreachable!()
        }
        fn advance_clock(&self, clock: usize, delta: f64) -> Result<(), ()> {
            self.history.borrow_mut().push((100 + clock, delta));
            if clock == 1 {
                self.registry.activate(0);
                self.registry.activate(1);
                self.registry.activate(2);
            }
            Ok(())
        }
        fn advance(&self, skill: usize, delta: Deltas) -> Result<(), ()> {
            assert_eq!(delta.cooldown, 0.);
            self.history.borrow_mut().push((skill, delta.timeline));
            if skill == 1 {
                self.registry.activate(0);
                self.registry.activate(1);
                self.registry.activate(2);
            }
            Ok(())
        }
        fn boundary(&self, _: usize) -> Result<(), ()> {
            Ok(())
        }
    }

    #[test]
    fn a_clock_can_activate_current_and_later_groups_before_their_turn() {
        let registry = Registry::new(Some(128));
        for (i, group) in [0, 3, 117].into_iter().enumerate() {
            registry.register(group, i, false);
        }
        registry.bind_clock(3, 1);
        registry.bind_clock(117, 2);
        let host = Skills {
            registry: &registry,
            history: RefCell::new(Vec::new()),
        };
        let delta = Deltas {
            timeline: 1.,
            cooldown: 2.,
        };
        registry.advance_all(&host, delta).unwrap();
        assert_eq!(
            &*host.history.borrow(),
            &[(101, 2.), (1, 1.), (102, 0.), (2, 0.)]
        );
        registry.advance_all(&host, delta).unwrap();
        assert_eq!(host.history.borrow()[4], (0, 1.));
    }

    #[test]
    fn activating_earlier_and_later_slots_in_the_same_frame() {
        let registry = Registry::new(Some(1));
        for id in 0..3 {
            registry.register(0, id, id == 1);
        }
        let host = Skills {
            registry: &registry,
            history: RefCell::new(Vec::new()),
        };
        let dt = Deltas {
            timeline: 1.,
            cooldown: 1.,
        };
        assert!(!registry.started(&host, 0).unwrap());
        registry.advance(&host, 0, dt).unwrap();
        assert!(registry.started(&host, 0).unwrap());
        registry.advance(&host, 0, dt).unwrap();
        assert_eq!(
            *host.history.borrow(),
            vec![(1, 1.), (2, 0.), (0, 1.), (1, 1.), (2, 0.)]
        );
    }
}
