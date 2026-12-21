//! CombatBuff 绑定的生命周期和触发器是切面的原对象。实例重建时重新绑定。
//! 调用上下文只在栈上有效，同步回调可重入，无须给每个动作创建函数对象。
use super::{
    battle::{
        buffs::{Clock, Deltas},
        lifecycle::*,
    },
    heap::Object,
    Callback, Data, Heap, R, V,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

/// BuffDefinitionOperationTarget 的只读端口与内联定义表。施加目标与生命周期
/// 的解析器可由装配流程替换，仍从目标读取，不作为固定入口绑定。
pub(super) struct Target {
    pub definitions: Callback,
    pub inline: V,
    pub before_output: Option<Callback>,
    pub before_added: Option<Callback>,
    pub before_applied: Option<Callback>,
    pub before_stack: Option<Callback>,
    pub applied: Option<Callback>,
    pub output: Option<Callback>,
}

impl Target {
    pub fn trace(&self, mut visit: impl FnMut(V)) {
        visit(self.inline);
        self.definitions.trace(&mut visit);
        for cb in [
            self.before_output,
            self.before_added,
            self.before_applied,
            self.before_stack,
            self.applied,
            self.output,
        ]
        .into_iter()
        .flatten()
        {
            cb.trace(&mut visit);
        }
    }
}

/// 一个 Buff 只有一组正在使用的来源和操作入口。来源或施法对象变化时同步换绑。
/// 它们与宿主实例同寿命，切面中只保存原有的动作数据。
pub(super) struct Operations {
    pub buff: V,
    pub resolve: Callback,
    pub current: OperationSource,
}

pub(super) struct OperationSource {
    pub source: V,
    pub cast: V,
    pub executor: V,
    pub handlers: V,
    pub execute: Callback,
    pub evaluate: Callback,
    pub prepare: Option<Callback>,
    pub end: Option<Callback>,
}

impl Operations {
    pub fn trace(&self, mut visit: impl FnMut(V)) {
        visit(self.buff);
        self.resolve.trace(&mut visit);
        let current = &self.current;
        visit(current.source);
        visit(current.cast);
        visit(current.executor);
        visit(current.handlers);
        current.execute.trace(&mut visit);
        current.evaluate.trace(&mut visit);
        if let Some(callback) = current.prepare {
            callback.trace(&mut visit);
        }
        if let Some(callback) = current.end {
            callback.trace(&mut visit);
        }
    }
}

/// 持续动作每次启用都可以换一组执行图。这里只保存当前 Buff 的绑定，
/// 真实的进度仍在 actionHost 内；切面恢复和新实例使用相同的装配过程。
#[derive(Clone, Default)]
pub(super) struct Actions {
    pub runtime: Cell<V>,
    pub part_transfer: Cell<V>,
    pub registrations: Cell<V>,
    pub affixes: Cell<V>,
    pub enabled: Cell<V>,
    pub triggered: Cell<V>,
    pub periodic: Option<Callback>,
    pub scheduled: V,
    pub external: Option<Callback>,
}

#[derive(Clone)]
pub(super) struct Binding {
    pub state: V,
    pub trigger: V,
    pub clock: Clock,
    pub periodic: bool,
    pub during_enable: bool,
    pub actions: Option<Rc<Actions>>,
}

/// 仅暴露没有引用字段的两种状态。批量推进期间不能调用宿主、分配对象或更改引用。
pub(super) struct States<'a>(&'a mut [Object]);

impl<'a> States<'a> {
    pub fn new(objects: &'a mut [Object]) -> Self {
        Self(objects)
    }

    #[inline]
    fn lifecycle(&mut self, id: V) -> &mut BuffLifecycle {
        let Data::Lifecycle(state) = &mut self.0[id.index()].data else {
            unreachable!()
        };
        state
    }

    #[inline]
    fn trigger(&mut self, id: V) -> &mut BuffTrigger {
        let Data::Trigger(state) = &mut self.0[id.index()].data else {
            unreachable!()
        };
        state
    }
}

/// 与容器的成员表同序，仅保存每次推进所需的固定引用和时钟选择。
/// 普通施加和切面恢复共用登记路径，回收时在执行回调前同步移除。
struct Step {
    lifecycle: V,
    trigger: V,
    clock: Clock,
    during_enable: bool,
    keywords: bool,
}

/// 新建和恢复都只绑定现有表的引用。容器可随时改变各表内容。
pub(super) struct Tables {
    pub members: V,
    pub member_ids: V,
    pub bindings: V,
    pub instances: V,
    pub groups: V,
    pub stacking_groups: V,
    pub cooldowns: V,
}

pub(super) struct Plan {
    pub tables: Tables,
    steps: RefCell<Vec<Step>>,
    pub pending: Cell<bool>,
}

impl Plan {
    pub fn new(tables: Tables) -> Self {
        Self {
            tables,
            steps: RefCell::default(),
            pending: Cell::default(),
        }
    }
    pub fn trace(&self, mut visit: impl FnMut(V)) {
        let t = &self.tables;
        for id in [
            t.members,
            t.member_ids,
            t.bindings,
            t.instances,
            t.groups,
            t.stacking_groups,
            t.cooldowns,
        ] {
            visit(id);
        }
        for step in self.steps.borrow().iter() {
            visit(step.lifecycle);
            visit(step.trigger);
        }
    }
    pub fn attach(&self, binding: &Binding, finished: bool, keywords: bool) {
        if finished {
            self.pending.set(true);
        }
        self.steps.borrow_mut().push(Step {
            lifecycle: binding.state,
            trigger: if binding.periodic {
                binding.trigger
            } else {
                V::U
            },
            clock: binding.clock,
            during_enable: binding.during_enable,
            keywords,
        })
    }
    pub fn detach(&self, index: usize) {
        self.steps.borrow_mut().remove(index);
    }
    pub fn last_finished(&self, states: &mut States, before: usize) -> Option<usize> {
        let entries = self.steps.borrow();
        entries[..before.min(entries.len())]
            .iter()
            .rposition(|step| states.lifecycle(step.lifecycle).finished)
    }
    pub fn next_keyword(&self, states: &mut States, start: usize) -> Option<usize> {
        self.steps
            .borrow()
            .iter()
            .enumerate()
            .skip(start)
            .find(|(_, step)| step.keywords && !states.lifecycle(step.lifecycle).finished)
            .map(|(index, _)| index)
    }
    pub fn advance(
        &self,
        states: &mut States,
        start: usize,
        deltas: Deltas,
    ) -> Option<(usize, Tick, u64)> {
        let entries = self.steps.borrow();
        for (index, step) in entries.iter().enumerate().skip(start) {
            let periodic = step.trigger != V::U;
            let mut next = states
                .lifecycle(step.lifecycle)
                .begin_tick(deltas.elapsed(step.clock), periodic || step.during_enable);
            let mut due = 0;
            if let Tick::Actions(elapsed) = next {
                if periodic {
                    due = states.trigger(step.trigger).due(elapsed);
                }
                if due == 0 && !step.during_enable {
                    next = states.lifecycle(step.lifecycle).lifetime(elapsed);
                }
            }
            if !matches!(next, Tick::Done) {
                return Some((index, next, due));
            }
        }
        None
    }
}

impl Binding {
    pub fn trace(&self, mut visit: impl FnMut(V)) {
        visit(self.state);
        visit(self.trigger);
        if let Some(plan) = &self.actions {
            visit(plan.runtime.get());
            visit(plan.part_transfer.get());
            visit(plan.registrations.get());
            visit(plan.affixes.get());
            visit(plan.enabled.get());
            visit(plan.triggered.get());
            visit(plan.scheduled);
            for action in [plan.periodic, plan.external].into_iter().flatten() {
                action.trace(&mut visit);
            }
        }
    }
}

pub(super) fn bind(h: &Heap, binding: Binding) -> R {
    if !binding.state.is_ref() || !h.read(binding.state, |s| matches!(s, Data::Lifecycle(_))) {
        return Err(h.error("Expected a Buff lifecycle at construction"));
    }
    if !binding.trigger.is_ref() || !h.read(binding.trigger, |s| matches!(s, Data::Trigger(_))) {
        return Err(h.error("Expected a Buff trigger at construction"));
    }
    Ok(h.alloc(Data::TickBinding(binding)))
}

pub(super) struct Buff<'a, T = ()> {
    pub heap: &'a Heap,
    pub owner: V,
    pub binding: Binding,
    pub context: T,
}

impl<T> BuffLifecycleHost for Buff<'_, T> {
    type Error = V;
    #[inline]
    fn update<U>(&self, visit: impl FnOnce(&mut BuffLifecycle) -> U) -> U {
        self.heap.write(self.binding.state, |data| {
            let Data::Lifecycle(state) = data else {
                unreachable!()
            };
            visit(state)
        })
    }
}

impl<T> Buff<'_, T> {
    #[inline]
    pub fn lifecycle<U>(&self, visit: impl FnOnce(&BuffLifecycle) -> U) -> U {
        self.heap.read(self.binding.state, |data| {
            let Data::Lifecycle(state) = data else {
                unreachable!()
            };
            visit(state)
        })
    }
}
