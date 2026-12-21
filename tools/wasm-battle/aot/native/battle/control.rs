//! 主控、闪避、连携窗口和技能槽的推进规则。帧内回调可以同步切人或施法，
//! 因此只保留本次输入的变更列表，不复制或另存运行时状态。
use std::cmp::Ordering;

#[derive(Clone, Copy, PartialEq)]
pub enum SwitchKind {
    Manual,
    Automatic,
    Skill,
    Recorded,
}

pub trait SwitchHost<Id> {
    type Error;
    fn presenting(&self) -> Result<bool, Self::Error>;
    fn blocked_by_presentation(&self, id: Id) -> Result<(), Self::Error>;
    fn blocked_by_tag(&self, id: Id, controlled: bool, entering: Id) -> Result<bool, Self::Error>;
    fn switching(&self, leaving: Id, entering: Id) -> Result<(), Self::Error>;
    fn set_control(&self, id: Id, controlled: bool) -> Result<(), Self::Error>;
    fn changed(&self, id: Id, controlled: bool) -> Result<(), Self::Error>;
    fn emit(&self, id: Id, controlled: bool) -> Result<(), Self::Error>;
}

/// 手排受阻只诊断，按键受阻直接取消。先完整写入双方身份，再通知角色和事件监听器。
pub fn apply_control<Id: Copy, H: SwitchHost<Id>>(
    host: &H,
    kind: SwitchKind,
    changes: &[(Id, bool)],
) -> Result<bool, H::Error> {
    if changes.is_empty() {
        return Ok(false);
    }
    let leaving = changes
        .iter()
        .find_map(|&(id, active)| (!active).then_some(id));
    let entering = changes
        .iter()
        .find_map(|&(id, active)| active.then_some(id));
    if host.presenting()? {
        match kind {
            SwitchKind::Recorded => return Ok(false),
            SwitchKind::Manual => host.blocked_by_presentation(entering.or(leaving).unwrap())?,
            _ => (),
        }
    }
    if let (Some(from), Some(to)) = (leaving, entering) {
        for &(id, controlled) in changes {
            // 技能主动切人跳过离场方门禁。
            if !controlled && kind == SwitchKind::Skill {
                continue;
            }
            if host.blocked_by_tag(id, controlled, to)? && kind == SwitchKind::Recorded {
                return Ok(false);
            }
        }
        host.switching(from, to)?;
    } else if kind == SwitchKind::Recorded {
        return Ok(false);
    }
    for &(id, controlled) in changes {
        host.set_control(id, controlled)?;
    }
    for &(id, controlled) in changes {
        host.changed(id, controlled)?;
    }
    for &(id, controlled) in changes {
        host.emit(id, controlled)?;
    }
    Ok(true)
}

/// 连携锁按入队顺序划分候选。同一区间内再按帧、队伍顺序和入队顺序比较。
#[derive(Clone, Copy)]
pub struct ComboOrder {
    pub locks_before: usize,
    pub opened: f64,
    pub operator_order: f64,
    pub activation: f64,
}

impl ComboOrder {
    pub fn compare(self, other: Self) -> Ordering {
        self.locks_before
            .cmp(&other.locks_before)
            .then_with(|| {
                self.opened
                    .partial_cmp(&other.opened)
                    .unwrap_or(Ordering::Equal)
            })
            .then_with(|| {
                self.operator_order
                    .partial_cmp(&other.operator_order)
                    .unwrap_or(Ordering::Equal)
            })
            .then_with(|| {
                self.activation
                    .partial_cmp(&other.activation)
                    .unwrap_or(Ordering::Equal)
            })
    }
}

#[derive(Clone, Copy)]
pub struct RingQte {
    pub start_remaining: f64,
    pub early: f64,
    pub duration: f64,
}

impl RingQte {
    pub fn active(self, remaining: f64) -> bool {
        let elapsed = self.start_remaining - remaining;
        elapsed >= self.early && elapsed <= self.early + self.duration
    }
}

/// 成功按下的判定逐条监听。这里只选取各个干员仍在监听的最新提示，保留首次出现的次序。
pub fn latest_hint<Id: Copy + Eq>(
    latest: &mut Vec<(Id, f64, Id)>,
    operator: Id,
    sequence: f64,
    registration: Id,
) {
    if let Some(entry) = latest.iter_mut().find(|(id, _, _)| *id == operator) {
        if entry.1 < sequence {
            *entry = (operator, sequence, registration);
        }
    } else if sequence > -1. {
        latest.push((operator, sequence, registration));
    }
}

pub fn changed_hints<'a, Id: Copy + Eq>(
    previous: &'a [Id],
    current: &'a [Id],
) -> impl Iterator<Item = (Id, bool)> + 'a {
    let removed = previous
        .iter()
        .filter(move |id| !current.contains(*id))
        .map(|id| (*id, false));
    let added = current
        .iter()
        .filter(move |id| !previous.contains(*id))
        .map(|id| (*id, true));
    removed.chain(added)
}

#[derive(Clone, Copy)]
pub struct DashTiming {
    pub input_cooldown: f64,
    pub second_interval: f64,
}

impl DashTiming {
    pub fn input_boundary(self) -> f64 {
        (self.input_cooldown - 1.).max(0.)
    }
    pub fn second_boundary(self) -> f64 {
        (self.second_interval - 1.).max(0.)
    }
}

#[derive(Clone, Copy)]
pub struct MultiDash {
    pub since_last: Option<f64>,
    pub count: f64,
}

pub struct DashReadiness {
    pub too_early: bool,
    pub limit_reached: bool,
}

impl MultiDash {
    pub fn starts_new_chain(self, timing: DashTiming) -> bool {
        self.since_last
            .map_or(true, |elapsed| elapsed >= timing.input_boundary())
    }

    pub fn next_count(self, timing: DashTiming) -> f64 {
        if self.starts_new_chain(timing) {
            1.
        } else {
            self.count + 1.
        }
    }

    pub fn inspect(self, timing: DashTiming, limit: f64) -> DashReadiness {
        let continuing = !self.starts_new_chain(timing);
        DashReadiness {
            too_early: continuing
                && self
                    .since_last
                    .is_some_and(|elapsed| elapsed < timing.second_boundary()),
            limit_reached: continuing && self.count >= limit,
        }
    }
}

#[derive(Clone, Copy)]
pub struct CenterWindows {
    pub block_attack: f64,
    pub allow_attack: f64,
    pub block_dash: f64,
}

impl CenterWindows {
    pub fn advance(self, frames: f64) -> Self {
        let remaining = |n: f64| {
            let next = n - frames;
            if next <= 0. {
                0.
            } else {
                next
            }
        };
        Self {
            block_attack: remaining(self.block_attack),
            allow_attack: remaining(self.allow_attack),
            block_dash: remaining(self.block_dash),
        }
    }
}

/// 初始时间非正的替换只由动作结束撤回。所有扣减先按 Math.fround 转换时间增量。
pub fn advance_replacement(remaining: f64, delta: f64) -> Option<(f64, bool)> {
    const EPSILON: f64 = 1e-5f32 as f64;
    if remaining <= EPSILON {
        return None;
    }
    let next = (remaining - delta as f32 as f64) as f32 as f64;
    Some((next, next <= EPSILON))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Switches(RefCell<Vec<(&'static str, u8)>>);

    impl SwitchHost<u8> for Switches {
        type Error = ();
        fn presenting(&self) -> Result<bool, ()> {
            Ok(false)
        }
        fn blocked_by_presentation(&self, _: u8) -> Result<(), ()> {
            unreachable!()
        }
        fn blocked_by_tag(&self, id: u8, controlled: bool, _: u8) -> Result<bool, ()> {
            self.0.borrow_mut().push(("tag", id));
            Ok(!controlled)
        }
        fn switching(&self, _: u8, to: u8) -> Result<(), ()> {
            self.0.borrow_mut().push(("switch", to));
            Ok(())
        }
        fn set_control(&self, id: u8, _: bool) -> Result<(), ()> {
            self.0.borrow_mut().push(("set", id));
            Ok(())
        }
        fn changed(&self, id: u8, _: bool) -> Result<(), ()> {
            self.0.borrow_mut().push(("changed", id));
            Ok(())
        }
        fn emit(&self, id: u8, _: bool) -> Result<(), ()> {
            self.0.borrow_mut().push(("emit", id));
            Ok(())
        }
    }

    #[test]
    fn recorded_switch_cancels_but_skill_switch_ignores_leaving_blocker() {
        let host = Switches::default();
        let changes = [(1, false), (3, true)];
        assert!(!apply_control(&host, SwitchKind::Recorded, &changes).unwrap());
        assert_eq!(host.0.take(), [("tag", 1)]);
        assert!(apply_control(&host, SwitchKind::Skill, &changes).unwrap());
        assert_eq!(
            host.0.take(),
            [
                ("tag", 3),
                ("switch", 3),
                ("set", 1),
                ("set", 3),
                ("changed", 1),
                ("changed", 3),
                ("emit", 1),
                ("emit", 3),
            ]
        );
    }

    #[test]
    fn queued_lock_precedes_team_order() {
        let older = ComboOrder {
            locks_before: 0,
            opened: 30.,
            operator_order: 3.,
            activation: 1.,
        };
        let later = ComboOrder {
            locks_before: 1,
            operator_order: 0.,
            activation: 3.,
            ..older
        };
        assert_eq!(older.compare(later), Ordering::Less);
        assert_eq!(
            older.compare(ComboOrder {
                locks_before: 0,
                ..later
            }),
            Ordering::Greater
        );
    }

    #[test]
    fn perfect_window_includes_both_edges_and_emits_only_changes() {
        let qte = RingQte {
            start_remaining: 40.,
            early: 2.,
            duration: 7.,
        };
        assert!(qte.active(38.) && qte.active(31.));
        assert!(!qte.active(30.9));
        assert_eq!(
            changed_hints(&[2, 1], &[3, 1]).collect::<Vec<_>>(),
            [(2, false), (3, true)]
        );
    }

    #[test]
    fn input_boundaries_exclude_the_current_frame() {
        let timing = DashTiming {
            input_cooldown: 20.,
            second_interval: 5.,
        };
        let dash = MultiDash {
            since_last: Some(4.),
            count: 2.,
        };
        let result = dash.inspect(timing, 2.);
        assert!(!result.too_early && result.limit_reached);
        assert_eq!(
            MultiDash {
                since_last: Some(19.),
                ..dash
            }
            .next_count(timing),
            1.
        );
        assert_eq!(advance_replacement(0., 1.), None);
        assert_eq!(advance_replacement(1., 1.), Some((0., true)));
    }
}
