//! Ability 事件的同阶段快照、优先级及动作上下文。注册目录属于战斗切面，
//! 以下类型只借用当前派发所需的数据，不保留跨事件的监听器副本。

// 与战斗切面 phases 的四个固定槽位保持一致。
#[repr(usize)]
#[derive(Clone, Copy)]
pub enum Phase {
    Callback,
    Action,
    Skill,
    Combo,
}

#[derive(Clone, Copy)]
pub enum Stage {
    Registered(Phase),
    Skills,
    Combo,
}

pub const ORDER: [Stage; 6] = [
    Stage::Registered(Phase::Callback),
    Stage::Registered(Phase::Action),
    Stage::Registered(Phase::Skill),
    Stage::Skills,
    Stage::Registered(Phase::Combo),
    Stage::Combo,
];

/// action 按优先级降序，同级按注册顺序。其余阶段按注册顺序追加。
pub fn insertion<E>(
    phase: Phase,
    count: usize,
    priority: f64,
    mut at: impl FnMut(usize) -> Result<f64, E>,
) -> Result<usize, E> {
    if !matches!(phase, Phase::Action) || count == 0 || at(count - 1)? >= priority {
        return Ok(count);
    }
    for index in 0..count - 1 {
        if at(index)? < priority {
            return Ok(index);
        }
    }
    Ok(count - 1)
}

/// 一次只解析当前阶段。先取齐所有监听器，再执行第一个回调。回调可立即递归发布，
/// 注销同阶段的其他监听器不改变本次快照，下一阶段读取的仍是实时注册目录。
pub fn snapshot<T: Copy, R, E>(
    count: usize,
    mut resolve: impl FnMut(usize) -> Result<T, E>,
    mut invoke: impl FnMut(T) -> Result<R, E>,
) -> Result<Option<R>, E> {
    if count == 0 {
        return Ok(None);
    }
    let first = resolve(0)?;
    if count == 1 {
        return invoke(first).map(Some);
    }
    const INLINE: usize = 6;
    let mut local = [first; INLINE];
    let len = count.min(INLINE);
    for (index, value) in local[1..len].iter_mut().enumerate() {
        *value = resolve(index + 1)?;
    }
    let mut tail = Vec::with_capacity(count - len);
    for index in len..count {
        tail.push(resolve(index)?);
    }
    for value in local[..len].iter().chain(&tail) {
        invoke(*value)?;
    }
    Ok(None)
}

#[derive(Clone, Copy)]
pub enum Endpoint {
    Source,
    Target,
}

impl Endpoint {
    pub fn name(self) -> &'static str {
        match self {
            Self::Source => "eventSource",
            Self::Target => "eventTarget",
        }
    }
}

/// 由正式契约中的 ABILITY_EVENT_ACTION_CONTEXT_BINDINGS 生成。
#[derive(Clone, Copy)]
pub struct Binding {
    pub input: Endpoint,
    pub trigger: Option<Endpoint>,
}

impl Binding {
    pub fn resolve<Id, E>(
        self,
        mut endpoint: impl FnMut(Endpoint) -> Result<Id, E>,
    ) -> Result<(Id, Option<Id>), E> {
        let input = endpoint(self.input)?;
        let trigger = self.trigger.map(endpoint).transpose()?;
        Ok((input, trigger))
    }
}

pub fn collected_value(current: f32, multiplier: f32, addition: f32) -> f32 {
    current * multiplier + addition
}

pub fn equal_output(left: f32, right: f32) -> bool {
    (left - right).abs() <= 1e-5f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn actions_keep_their_order_at_equal_priority() {
        let priorities = [12., 10., 10., -1.];
        let position = |phase, value| {
            insertion(phase, priorities.len(), value, |i| {
                Ok::<_, ()>(priorities[i])
            })
            .unwrap()
        };
        assert_eq!(position(Phase::Action, 10.), 3);
        assert_eq!(position(Phase::Action, 11.), 1);
        assert_eq!(position(Phase::Callback, 99.), 4);
    }

    #[test]
    fn reentry_observes_removal_before_the_outer_snapshot_finishes() {
        let entries = RefCell::new((0..10).collect::<Vec<_>>());
        let mut seen = Vec::new();
        let resolve = |index: usize| Ok::<_, ()>(entries.borrow()[index]);
        snapshot(10, resolve, |item| {
            seen.push(item);
            if item == 0 {
                entries.borrow_mut().remove(8);
                snapshot(9, resolve, |next| {
                    seen.push(next + 10);
                    Ok(())
                })?;
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(
            seen,
            [0, 10, 11, 12, 13, 14, 15, 16, 17, 19, 1, 2, 3, 4, 5, 6, 7, 8, 9]
        );
    }
}
