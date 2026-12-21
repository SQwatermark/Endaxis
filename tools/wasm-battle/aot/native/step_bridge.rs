//! 运行实例只保存绑定到图的入口与子图句柄。切面数据始终由 ActionNode 持有。
use super::state_fields::Field;
use super::{
    battle::{
        action_step::{self, ActionNode, Phase, ResetReason, Status, StepHost},
        actions::{BranchPlan, Channel, Condition, Domain, Repeat},
    },
    generated::{calls, fields, keys},
    Callback, Data, Heap, Method, R, V,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

pub(crate) mod programs;
pub(crate) use programs::Programs;

pub fn create(h: &Heap, id: V, data: V, status: V, executed: V, permitted: V) -> R {
    let invalid = || h.error("Invalid initial action step state");
    Ok(h.alloc(Data::ActionNode(ActionNode {
        id,
        data,
        status: Status::decode(status).ok_or_else(invalid)?,
        executed: bool::decode(executed).ok_or_else(invalid)?,
        permitted: bool::decode(permitted).ok_or_else(invalid)?,
    })))
}

/// bindCombatOperations 四个入口共用的捕获环境。业务处理器由宿主装配，动态对象保留原读法。
pub(crate) enum Handlers {
    Fixed([Handler; Domain::COUNT]),
    Dynamic(V),
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Handler {
    pub(crate) receiver: V,
    /// 原型方法在编译时已知。具有自有方法的对象保持动态分派。
    pub(crate) layout: u16,
}

impl Handlers {
    pub(crate) fn trace(&self, mut visit: impl FnMut(V)) {
        match self {
            Self::Fixed(slots) => slots.iter().for_each(|slot| visit(slot.receiver)),
            Self::Dynamic(object) => visit(*object),
        }
    }
}

/// 追踪包装、外部监听等需要保留实际函数的动作。
pub(crate) struct Callbacks {
    execute: Callback,
    tick: Option<Callback>,
    end: Option<Callback>,
    reset: Option<Callback>,
    inline: Option<Callback>,
    inline_only: bool,
}

impl Callbacks {
    fn trace(&self, visit: &mut impl FnMut(V)) {
        self.execute.trace(&mut *visit);
        for callback in [self.tick, self.end, self.reset, self.inline]
            .into_iter()
            .flatten()
        {
            callback.trace(&mut *visit);
        }
    }
    pub fn invoke(&self, h: &Heap, phase: Phase, value: V) -> R {
        let method = match phase {
            Phase::Execute | Phase::Instant => Some(self.execute),
            Phase::Tick => self.tick,
            Phase::End => self.end,
            Phase::Reset => self.reset,
        };
        let Some(method) = method else {
            return Ok(V::U);
        };
        if matches!(phase, Phase::Tick | Phase::Reset) {
            method.invoke(h, &[value])
        } else {
            method.invoke(h, &[])
        }
    }
    pub fn inline(&self, h: &Heap, create: bool) -> R {
        match self.inline {
            Some(callback) => callback.invoke(h, &[V::bool(create)]),
            None => Ok(V::U),
        }
    }
}

/// 光环子图的执行实例只存在于当前绑定中，切面保存的是 influences 中的执行状态。
pub(crate) struct AuraBinding {
    pub parameters: V,
    pub influences: V,
    pub counts: V,
    pub callbacks: V,
    pub enter: V,
    pub exit: V,
    pub changed: Option<Callback>,
    pub targets: Callback,
    pub apply: Callback,
    pub finish: Callback,
}

/// 同一操作可以由叶子、持续查询或生命下限回调发起。只绑定不会随调用改变的执行器。
#[derive(Clone, Copy)]
pub(crate) struct BoundOperation {
    pub step: V,
    pub domain: Domain,
    pub handler: Handler,
}

impl BoundOperation {
    fn trace(self, visit: &mut impl FnMut(V)) {
        visit(self.step);
        visit(self.handler.receiver);
    }
}

/// 条件和分支没有私有的进度副本。child/children 对应原工厂闭包捕获的运行实例，
/// 换输入或恢复切面时可重建；执行进度、分支选择仍在 ActionNode.data。
pub(crate) enum Node {
    Callbacks(Box<Callbacks>),
    Aura(Box<AuraBinding>),
    Projectile(V),
    Operation(BoundOperation),
    Continuous {
        op: BoundOperation,
        interval: f32,
    },
    HealthFloor {
        op: BoundOperation,
        after: V,
        child: Cell<V>,
    },
    Boundary {
        step: V,
        skills: V,
    },
    Mark {
        step: V,
        method: V,
    },
    Test(Condition<V>),
    Guard {
        condition: V,
        entry: V,
        child: Cell<V>,
    },
    Branch {
        action: V,
        plan: Rc<BranchPlan<V>>,
        probe: V,
        children: RefCell<Vec<V>>,
    },
    Once {
        child: V,
        delayed: bool,
    },
    Targets {
        parameters: V,
        entry: V,
        bound: Cell<(V, V)>,
    },
    Repeat {
        rule: Rc<Repeat>,
        entry: V,
        child: Cell<V>,
    },
    Channel {
        rule: Rc<Channel>,
        target: V,
        entry: V,
        bound: Cell<(V, V)>,
    },
    Macro {
        entry: V,
        program: V,
        scope: V,
        inline: bool,
        child: Cell<V>,
    },
    Jump {
        condition: V,
        destination: V,
    },
    Animation {
        parameters: V,
        entry: V,
        child: Cell<V>,
    },
}

impl Node {
    pub(crate) fn callbacks(
        h: &Heap,
        step: V,
        inline: Option<Callback>,
        inline_only: bool,
    ) -> Result<Self, V> {
        let optional = |method: Method| (!method.is_nullish()).then(|| method.bind(h, step));
        Ok(Self::Callbacks(Box::new(Callbacks {
            execute: calls::try_execute(h, step)?.bind(h, step),
            tick: optional(calls::tick(h, step)?),
            end: optional(calls::end(h, step)?),
            reset: optional(calls::reset(h, step)?),
            inline,
            inline_only,
        })))
    }
    fn trace(&self, visit: &mut impl FnMut(V)) {
        match self {
            Self::Callbacks(methods) => methods.trace(visit),
            Self::Aura(binding) => {
                for value in [
                    binding.parameters,
                    binding.influences,
                    binding.counts,
                    binding.callbacks,
                    binding.enter,
                    binding.exit,
                ] {
                    visit(value);
                }
                if let Some(changed) = binding.changed {
                    changed.trace(&mut *visit);
                }
                binding.targets.trace(&mut *visit);
                binding.apply.trace(&mut *visit);
                binding.finish.trace(&mut *visit);
            }
            Self::Projectile(instance) => visit(*instance),
            Self::Operation(op) | Self::Continuous { op, .. } => op.trace(visit),
            Self::HealthFloor { op, after, child } => {
                op.trace(visit);
                visit(*after);
                visit(child.get());
            }
            Self::Boundary { step, skills }
            | Self::Mark {
                step,
                method: skills,
            } => {
                visit(*step);
                visit(*skills);
            }
            Self::Test(test) => match test {
                Condition::Any(inputs) | Condition::Check(inputs) => visit(*inputs),
                Condition::Invert => (),
            },
            Self::Guard {
                condition,
                entry,
                child,
            } => {
                visit(*condition);
                visit(*entry);
                visit(child.get());
            }
            Self::Branch {
                action,
                probe,
                children,
                ..
            } => {
                visit(*action);
                visit(*probe);
                for &child in children.borrow().iter() {
                    visit(child);
                }
            }
            Self::Once { child, .. } => visit(*child),
            Self::Channel {
                target: parameters,
                entry,
                bound,
                ..
            }
            | Self::Targets {
                parameters,
                entry,
                bound,
            } => {
                visit(*parameters);
                visit(*entry);
                let (previous, child) = bound.get();
                visit(previous);
                visit(child);
            }
            Self::Repeat { entry, child, .. } => {
                visit(*entry);
                visit(child.get());
            }
            Self::Macro {
                entry,
                program,
                scope,
                child,
                ..
            } => {
                visit(*entry);
                visit(*program);
                visit(*scope);
                visit(child.get());
            }
            Self::Jump {
                condition,
                destination,
            } => {
                visit(*condition);
                visit(*destination);
            }
            Self::Animation {
                parameters,
                entry,
                child,
            } => {
                visit(*parameters);
                visit(*entry);
                visit(child.get());
            }
        }
    }
    pub(crate) fn has_tick(&self) -> bool {
        match self {
            Self::Callbacks(methods) => methods.tick.is_some(),
            Self::Aura(_)
            | Self::Continuous { .. }
            | Self::Branch { .. }
            | Self::Channel { .. }
            | Self::Repeat { .. }
            | Self::Jump { .. }
            | Self::Animation { .. }
            | Self::Macro { inline: false, .. } => true,
            _ => false,
        }
    }
    pub(crate) fn inline_only(&self) -> bool {
        match self {
            Self::Callbacks(methods) => methods.inline_only,
            Self::Macro { inline, .. } => *inline,
            _ => false,
        }
    }
    pub(crate) fn has_inline(&self) -> bool {
        match self {
            Self::Callbacks(methods) => methods.inline.is_some(),
            Self::Guard { .. } | Self::Macro { inline: true, .. } => true,
            _ => false,
        }
    }
}

pub(crate) struct Entry {
    pub(crate) state: V,
    pub(crate) id: V,
    pub(crate) data: V,
    pub(crate) node: Node,
}

/// 回调可能追加节点，不能借用表中的元素跨越回调。
pub(crate) struct Bindings {
    pub(crate) handlers: V,
    entries: Vec<Rc<Entry>>,
    /// 消费节点、输入路径与条件节点 ID 是原调用标识的三部分。仅创建子图时编码切面键。
    evaluations: Vec<([V; 3], V)>,
}

impl Bindings {
    pub(crate) fn trace(&self, mut visit: impl FnMut(V)) {
        visit(self.handlers);
        for (key, graph) in &self.evaluations {
            for &v in key {
                visit(v);
            }
            visit(*graph);
        }
        for entry in &self.entries {
            visit(entry.state);
            entry.node.trace(&mut visit);
        }
    }
}

fn check_node(h: &Heap, state: V) -> Result<(V, V), V> {
    if state.is_ref() {
        if let Some(fields) = h.read(state, |d| match d {
            Data::ActionNode(node) => Some((node.id, node.data)),
            _ => None,
        }) {
            return Ok(fields);
        }
    }
    Err(h.error("Expected an action graph node state"))
}

/// 图实例只创建一张表。恢复时按实际绑定数量预留空间，正常执行仍按 next 懒绑定。
pub(crate) fn bindings(h: &Heap, handlers: V, capacity: usize) -> V {
    h.alloc(Data::ActionBindings(Box::new(Bindings {
        handlers,
        entries: Vec::with_capacity(capacity),
        evaluations: Vec::new(),
    })))
}

/// 创建时允许恢复过程递归绑定子图。这里不能跨执行器回调持有借用。
pub(crate) fn evaluation(h: &Heap, bindings: V, key: [V; 3], create: impl FnOnce() -> R) -> R {
    if let Some(graph) = h.read(bindings, |data| {
        let Data::ActionBindings(table) = data else {
            unreachable!()
        };
        table
            .evaluations
            .iter()
            .find_map(|(id, graph)| (*id == key).then_some(*graph))
    }) {
        return Ok(graph);
    }
    let graph = create()?;
    h.write(bindings, |data| {
        let Data::ActionBindings(table) = data else {
            unreachable!()
        };
        if let Some(entry) = table.evaluations.iter_mut().find(|(id, _)| *id == key) {
            entry.1 = graph;
        } else {
            table.evaluations.push((key, graph));
        }
    });
    Ok(graph)
}

pub(crate) fn attach(h: &Heap, bindings: V, state: V, node: Node) -> Result<(), V> {
    let (id, execution_data) = check_node(h, state)?;
    h.write(bindings, |data| {
        let Data::ActionBindings(table) = data else {
            unreachable!()
        };
        table.entries.push(Rc::new(Entry {
            state,
            id,
            data: execution_data,
            node,
        }));
    });
    Ok(())
}

/// 独立的 advanceActionStep 接收结构化宿主，正式图入口由适配器静态实现。
pub(crate) trait Dispatch {
    fn invoke(&self, h: &Heap, phase: Phase, value: V) -> R;
    fn has_tick(&self, h: &Heap) -> Result<bool, V>;
    fn gate(&self, _: &Heap) -> Option<Result<bool, V>> {
        None
    }
    fn policy_owner(&self, owner: V) -> V {
        owner
    }
}

impl Dispatch for V {
    fn invoke(&self, h: &Heap, phase: Phase, value: V) -> R {
        let method = match phase {
            Phase::Execute | Phase::Instant => {
                return calls::try_execute(h, *self)?.invoke(h, *self, &[])
            }
            Phase::Reset => calls::reset(h, *self)?,
            Phase::Tick => calls::tick(h, *self)?,
            Phase::End => calls::end(h, *self)?,
        };
        if method.is_nullish() {
            return Ok(V::U);
        }
        if phase == Phase::End {
            method.invoke(h, *self, &[])
        } else {
            method.invoke(h, *self, &[value])
        }
    }
    fn has_tick(&self, h: &Heap) -> Result<bool, V> {
        calls::tick(h, *self).map(|m| m.truth(h))
    }
}

pub(crate) struct Host<'a, D> {
    h: &'a Heap,
    pub(crate) step: D,
    state: V,
    owner: V,
}

pub(crate) fn at<D>(
    h: &Heap,
    bindings: V,
    index: usize,
    owner: V,
    bind: impl FnOnce(Rc<Entry>) -> D,
) -> Option<Host<'_, D>> {
    h.read(bindings, |data| {
        let Data::ActionBindings(table) = data else {
            return None;
        };
        let entry = table.entries.get(index)?;
        Some(Host {
            h,
            step: bind(Rc::clone(entry)),
            state: entry.state,
            owner,
        })
    })
}

impl<D: Dispatch> StepHost for Host<'_, D> {
    type Error = V;
    type Object = V;

    fn update<T>(&self, visit: impl FnOnce(&mut ActionNode<V>) -> T) -> T {
        self.h.write(self.state, |state| {
            let Data::ActionNode(s) = state else {
                unreachable!()
            };
            visit(s)
        })
    }
    fn inspect<T>(&self, visit: impl FnOnce(&ActionNode<V>) -> T) -> T {
        self.h.read(self.state, |state| {
            let Data::ActionNode(s) = state else {
                unreachable!()
            };
            visit(s)
        })
    }
    fn execution_policy(&self) -> Result<(V, bool), V> {
        let policy = fields::execution_policy(self.h, self.step.policy_owner(self.owner))?;
        let invert = fields::result_mode(self.h, policy)? == keys::INVERT_NEXT_RESULT;
        Ok((policy, invert))
    }
    fn clear_inversion(&self, policy: V) -> Result<(), V> {
        self.h
            .set(policy, keys::RESULT_MODE, keys::NORMAL)
            .map(drop)
    }
    fn can_execute(&self) -> Result<bool, V> {
        if let Some(allowed) = self.step.gate(self.h) {
            return allowed;
        }
        let allowed = calls::can_execute(self.h, self.owner)?.invoke(self.h, self.owner, &[])?;
        Ok(self.h.truth(allowed))
    }
    fn execute(&self) -> Result<bool, V> {
        self.step
            .invoke(self.h, Phase::Execute, V::U)
            .map(|v| self.h.truth(v))
    }
    fn has_tick(&self) -> Result<bool, V> {
        self.step.has_tick(self.h)
    }
    fn reset(&self, reason: Option<ResetReason>) -> Result<(), V> {
        self.step
            .invoke(
                self.h,
                Phase::Reset,
                match reason {
                    Some(ResetReason::Normal) => keys::NORMAL,
                    Some(ResetReason::AfterInstant) => keys::AFTER_INSTANT,
                    None => V::U,
                },
            )
            .map(drop)
    }
    fn tick(&self, delta: f64) -> Result<(), V> {
        self.step
            .invoke(self.h, Phase::Tick, V::num(delta))
            .map(drop)
    }
    fn end(&self) -> Result<(), V> {
        self.step.invoke(self.h, Phase::End, V::U).map(drop)
    }
}

pub(crate) fn phase(h: &Heap, value: V) -> Result<Phase, V> {
    match value {
        keys::TICK => Ok(Phase::Tick),
        keys::END => Ok(Phase::End),
        keys::RESET => Ok(Phase::Reset),
        keys::EXECUTE => Ok(Phase::Execute),
        keys::INSTANT => Ok(Phase::Instant),
        _ => Err(h.error("Unknown action step phase")),
    }
}

pub(crate) fn reset_reason(h: &Heap, value: V) -> Result<Option<ResetReason>, V> {
    match value {
        keys::NORMAL => Ok(Some(ResetReason::Normal)),
        keys::AFTER_INSTANT => Ok(Some(ResetReason::AfterInstant)),
        V::U => Ok(None),
        _ => Err(h.error("Unknown action step reset reason")),
    }
}

/// 独立的 advanceActionStep 也能接受未绑定到动作图的宿主。
pub fn advance(h: &Heap, phase_value: V, step: V, state: V, owner: V, delta: V, reason: V) -> R {
    check_node(h, state)?;
    let host = Host {
        h,
        step,
        state,
        owner,
    };
    action_step::advance(
        &host,
        phase(h, phase_value)?,
        h.num(delta),
        reset_reason(h, reason)?,
    )
    .map(V::bool)
}
