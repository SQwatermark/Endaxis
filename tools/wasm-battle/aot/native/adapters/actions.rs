//! 动作图的执行进度和关闭标志属于原序列。内联图只继承根序列的实时准入条件。
use super::action_definitions as defs;
use super::actions_ports::{
    self as port, action_graph_execution as slots, call, combat_action_sequence_runtime as runtime,
    keys as k, operation_step as operation, read, sequence_graph_host as host, write,
};
use super::{arg, operations, values, Data, Heap, R, V};
#[path = "aura.rs"]
mod aura;
#[path = "action_leaves.rs"]
mod leaves;
#[path = "action_program.rs"]
mod program;
#[path = "action_host.rs"]
pub(super) mod setup;
use crate::{
    battle::{
        action_step::Phase,
        actions::{
            self as sequence, BranchKind, Channel, Condition, Domain, Repeat, RepeatMode, ScanClock,
        },
    },
    step_bridge::{self, BoundOperation, Handler, Node},
};
pub(super) use program::macro_parameters;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use step_bridge::programs::Instruction;

pub(super) fn bound_handlers(h: &Heap, graph: V) -> V {
    h.read(h.fixed(graph, slots::BINDINGS), |data| match data {
        Data::ActionBindings(table) => table.handlers,
        _ => unreachable!("graph without action bindings"),
    })
}

fn handlers(h: &Heap, owner: V) -> V {
    if !h.known_instance(owner, host::LAYOUT) {
        return V::U;
    }
    let runtime = h.fixed(owner, host::RUNTIME);
    operations::handler_table(h, h.fixed(runtime, runtime::OPERATIONS)).unwrap_or(V::U)
}

/// 仅供仍需要外部函数的动作和诊断追踪包装。节点与切面已经由原绑定过程写入。
pub(super) fn attach(h: &Heap, graph: V, step: V, saved: V) -> R {
    let state = if saved == V::U {
        let nodes = read::nodes(h, h.fixed(graph, slots::RUNTIME_STATE))?;
        let Some(index) = h.collection_len(nodes).checked_sub(1) else {
            return Err(h.error("Missing action node after binding"));
        };
        h.array_get(nodes, index)
    } else {
        saved
    };
    let inline = read::inline(h, step)?;
    let node = Node::callbacks(
        h,
        step,
        h.truth(inline).then(|| h.bind_callback(inline, step)),
        h.truth(read::inline_only(h, step)?),
    )?;
    step_bridge::attach(h, h.fixed(graph, slots::BINDINGS), state, node)?;
    Ok(step)
}

fn not_null(value: V) -> V {
    if value.is_nullish() {
        V::U
    } else {
        value
    }
}

fn copy(h: &Heap, value: V) -> R {
    h.spread(h.object(&[]), value)
}

fn entry(h: &Heap, reference: V) -> R {
    h.get(reference, k::SEQUENCE)
}

pub(super) fn fresh_data(h: &Heap, step: V) -> R {
    program::state(h, step, defs::operation_state(h, &[step])?, V::U)
}

/// HealthFloorStep 和追踪器持有实际的 OperationStep，与原生节点共用调用入口。
pub(super) fn operation_step(h: &Heap, step: V, phase: Phase) -> R {
    let context = h.fixed(step, operation::OPERATION_CONTEXT);
    let result = operations::run(
        h,
        h.fixed(step, operation::RUNTIME),
        context,
        phase,
        &[
            h.fixed(step, operation::STEP),
            context,
            h.fixed(step, operation::DATA),
        ],
        Domain::Unknown,
        Handler::default(),
    )?;
    Ok(if phase == Phase::Execute {
        result
    } else {
        V::U
    })
}

/// 状态对象由外部切面持有，绑定只缓存执行所需的定义和运行句柄。
#[derive(Clone, Copy)]
struct Context<'a> {
    h: &'a Heap,
    graph: V,
    host: V,
    id: V,
    data: V,
}

pub(super) fn definition(h: &Heap, graph: V, id: V) -> Result<(V, V), V> {
    let nodes = read::nodes(h, h.fixed(graph, slots::PROGRAM))?;
    let node = h.map_value(nodes, id);
    let definition = read::action(h, node)?;
    let next = read::next(h, node)?;
    let scope = h.fixed(graph, slots::MACRO);
    if !scope.is_nullish() {
        let substitute = read::substitute(h, scope)?;
        if !substitute.is_nullish() {
            let action = h
                .bind_callback(substitute, scope)
                .invoke(h, &[definition])?;
            if !action.is_nullish() {
                return Ok((action, next));
            }
        }
    }
    Ok((definition, next))
}

pub(super) fn bind(h: &Heap, graph: V, id: V, action: V, saved: V, next: V) -> Result<bool, V> {
    let host = h.fixed(graph, slots::HOST);
    if !h.known_instance(host, host::LAYOUT) || h.truth(h.fixed(host, host::TRACE)) {
        return Ok(false);
    }
    let data = if saved == V::U {
        V::U
    } else {
        read::data(h, saved)?
    };
    let mut context = Context {
        h,
        graph,
        host,
        id,
        data,
    };
    let handlers = bound_handlers(h, graph);
    let Some(node) = context.create(action, handlers)? else {
        return Ok(false);
    };
    let state = if saved == V::U {
        let nodes = read::nodes(h, h.fixed(graph, slots::RUNTIME_STATE))?;
        let state = step_bridge::create(h, id, context.data, k::PENDING, V::F, V::F)?;
        h.array_set(nodes, h.collection_len(nodes), state)?;
        state
    } else {
        saved
    };
    h.write_fixed(graph, slots::NEXT, next);
    step_bridge::attach(h, h.fixed(graph, slots::BINDINGS), state, node)?;
    Ok(true)
}

impl Context<'_> {
    fn data(&mut self, kind: V, expected: &str, create: impl FnOnce() -> R) -> Result<(), V> {
        if self.data.is_nullish() {
            self.data = create()?;
        } else if read::kind(self.h, self.data)? != kind {
            return Err(self.h.error(&format!(
                "expected {expected} state: {}",
                self.h.string(self.id)
            )));
        }
        Ok(())
    }

    fn create(&mut self, action: V, handlers: V) -> Result<Option<Node>, V> {
        let h = self.h;
        let bound = match program::instruction(h, action)? {
            Instruction::External => return Ok(None),
            Instruction::Test(test) => {
                self.data(
                    k::STATELESS,
                    if matches!(test, Condition::Any(_)) {
                        "condition"
                    } else {
                        "check"
                    },
                    || Ok(defs::stateless(h)),
                )?;
                Node::Test(test)
            }
            Instruction::Guard { condition, entry } => {
                self.data(k::GRAPH_GUARD, "guard", || {
                    Ok(h.record(defs::BODY, &[k::GRAPH_GUARD, V::NULL]))
                })?;
                Node::Guard {
                    condition,
                    entry,
                    child: Cell::new(V::U),
                }
            }
            Instruction::Branch(plan) => {
                let restoring = !self.data.is_nullish();
                self.data(k::GRAPH_BRANCH, "branch", || {
                    Ok(h.record(
                        defs::BRANCH,
                        &[k::GRAPH_BRANCH, V::NULL, h.collection_new("Map", &[])?],
                    ))
                })?;
                let probe = if plan.kind == BranchKind::Physics {
                    h.record(defs::PROBE, &[k::PHYSICS_CAST, plan.input])
                } else {
                    V::U
                };
                let children = RefCell::new(Vec::new());
                if restoring {
                    Branch {
                        context: self,
                        plan: &plan,
                        probe,
                        children: &children,
                        argument: V::U,
                    }
                    .restore()?;
                }
                Node::Branch {
                    action,
                    plan,
                    probe,
                    children,
                }
            }
            Instruction::Macro {
                entry,
                program,
                ids,
                args,
            } => self.create_macro(entry, program, ids, args)?,
            Instruction::Once { entry, key } => {
                self.data(k::GRAPH_ONCE, "once", || {
                    Ok(h.record(defs::ONCE, &[k::GRAPH_ONCE, V::F, V::NULL]))
                })?;
                let host = if key == V::U {
                    self.host
                } else {
                    let query = h.record(defs::CONTEXT, &[k::CONTEXT, key]);
                    let targets =
                        host::targets(h, self.host, &[h.record(defs::TARGETS, &[query])])?;
                    let first = h.array_get(targets, 0);
                    host::with_saved_input(
                        h,
                        self.host,
                        &[if first.is_nullish() { V::NULL } else { first }],
                    )?
                };
                let child = self.make_body(entry, host)?;
                Node::Once {
                    child,
                    delayed: key != V::U,
                }
            }
            Instruction::Targets { parameters, entry } => {
                self.data(k::GRAPH_TARGETS, "target loop", || {
                    Ok(h.record(defs::BODY, &[k::GRAPH_TARGETS, V::NULL]))
                })?;
                Node::Targets {
                    parameters,
                    entry,
                    bound: Cell::new((V::U, V::U)),
                }
            }
            Instruction::Jump {
                condition,
                destination,
            } => {
                self.data(k::GRAPH_JUMP, "jump", || {
                    Ok(h.record(
                        defs::JUMP,
                        &[k::GRAPH_JUMP, port::create_timeline_jump_state(h, &[])?],
                    ))
                })?;
                Node::Jump {
                    condition,
                    destination,
                }
            }
            Instruction::Animation { parameters, entry } => {
                self.data(k::GRAPH_ANIMATION, "animation", || {
                    Ok(h.record(
                        defs::ANIMATION,
                        &[k::GRAPH_ANIMATION, V::F, V::num(0.0), V::NULL, V::NULL],
                    ))
                })?;
                Node::Animation {
                    parameters,
                    entry,
                    child: Cell::new(V::U),
                }
            }
            Instruction::Repeat { rule, entry } => self.repeating(rule, entry)?,
            Instruction::Channel {
                rule,
                target,
                entry,
            } => {
                self.data(k::CHANNELING, "channeling", || {
                    Ok(h.record(
                        defs::CHANNEL,
                        &[k::CHANNELING, port::create_channeling_action_state(h, &[])?],
                    ))
                })?;
                Node::Channel {
                    rule,
                    target,
                    entry,
                    bound: Cell::new((V::U, V::U)),
                }
            }
            Instruction::Aura {
                parameters,
                enter,
                exit,
            } => aura::bind(self, parameters, enter, exit)?,
            Instruction::Boundary { skills } => self.bind_boundary(action, skills)?,
            Instruction::Projectile => {
                let runtime = h.fixed(self.host, host::RUNTIME);
                let context = h.fixed(self.host, host::CONTEXT);
                let instance = port::projectile_launch_step::new(h, &[action, runtime, context])?;
                self.data = program::state(
                    h,
                    action,
                    step_bridge::programs::OperationState::Stateless,
                    self.data,
                )?;
                Node::Projectile(instance)
            }
            Instruction::Mark { method } => {
                self.data = program::state(
                    h,
                    action,
                    step_bridge::programs::OperationState::Stateless,
                    self.data,
                )?;
                Node::Mark {
                    step: action,
                    method,
                }
            }
            Instruction::Continuous { domain, interval } => {
                self.bind_continuous(leaves::bind(h, action, handlers, domain), interval)?
            }
            Instruction::HealthFloor {
                domain,
                state,
                after,
            } => {
                self.data = program::state(h, action, state, self.data)?;
                self.bind_floor(leaves::bind(h, action, handlers, domain), after)?
            }
            Instruction::Operation {
                domain,
                state,
                anonymous_damage,
            } => {
                let step = if anonymous_damage {
                    let copy = copy(h, action)?;
                    let call_site = read::call_site(h, h.fixed(self.graph, slots::RUNTIME_STATE))?;
                    let identity = slots::identity(h, self.graph, &[self.id])?;
                    h.define(
                        copy,
                        k::KEY,
                        port::derive_anonymous_damage_step_key(h, &[call_site, identity])?,
                    );
                    copy
                } else {
                    action
                };
                self.data = program::state(h, step, state, self.data)?;
                Node::Operation(leaves::bind(h, step, handlers, domain))
            }
        };
        if matches!(
            bound,
            Node::Guard { .. } | Node::Macro { .. } | Node::Animation { .. }
        ) && read::body(h, self.data)? != V::NULL
        {
            self.body(&bound, true)?;
        }
        Ok(Some(bound))
    }

    fn create_macro(&mut self, entry: V, program: V, ids: V, args: V) -> Result<Node, V> {
        let h = self.h;
        self.data(k::GRAPH_MACRO, "macro", || {
            Ok(h.record(defs::BODY, &[k::GRAPH_MACRO, V::NULL]))
        })?;
        let program = if program == V::U {
            h.fixed(self.graph, slots::PROGRAM)
        } else {
            program
        };
        let substitute = if h.truth(args) {
            port::bind_macro_parameters(h, &[args])?
        } else {
            V::U
        };
        let identities = if ids == V::U {
            V::U
        } else {
            let object = h.object(&[]);
            for (node, value) in h.entries(ids)? {
                h.define(object, node, slots::identity(h, self.graph, &[value])?);
            }
            object
        };
        let scope = h.record(defs::SCOPE, &[substitute, identities]);
        Ok(Node::Macro {
            entry,
            program,
            scope,
            inline: ids != V::U,
            child: Cell::new(V::U),
        })
    }

    fn make_body(&self, entry: V, host: V) -> R {
        let h = self.h;
        let saved = not_null(read::body(h, self.data)?);
        let child = slots::child(h, self.graph, &[self.id, V::num(0.0), entry, saved, host])?;
        write::body(h, self.data, h.fixed(child, slots::RUNTIME_STATE))?;
        Ok(child)
    }

    // 所有新引用都经过绑定表的写入入口，不跨子图构造或调用持有堆借用。
    fn remember(&self, update: impl FnOnce()) {
        let table = self.h.fixed(self.graph, slots::BINDINGS);
        self.h.write(table, |_| update());
    }

    fn body(&self, node: &Node, create: bool) -> R {
        let child = match node {
            Node::Guard { child, .. }
            | Node::Macro { child, .. }
            | Node::Animation { child, .. } => child,
            _ => unreachable!(),
        };
        if !create || child.get() != V::U {
            return Ok(child.get());
        }
        let h = self.h;
        let saved = not_null(read::body(h, self.data)?);
        let body = match *node {
            Node::Guard { entry, .. } => {
                slots::child(h, self.graph, &[self.id, V::num(0.0), entry, saved])?
            }
            Node::Animation { entry, .. } => {
                let host = host::with_saved_input(h, self.host, &[read::target(h, self.data)?])?;
                slots::child(h, self.graph, &[self.id, V::num(0.0), entry, saved, host])?
            }
            Node::Macro {
                entry,
                program,
                scope,
                inline,
                ..
            } => {
                if inline {
                    let state = h.fixed(self.graph, slots::RUNTIME_STATE);
                    defs::new_graph(
                        h,
                        &[
                            program,
                            entry,
                            read::invocation(h, state)?,
                            self.host,
                            saved,
                            read::call_site(h, state)?,
                            scope,
                        ],
                    )?
                } else {
                    slots::child(
                        h,
                        self.graph,
                        &[
                            self.id,
                            V::num(0.0),
                            entry,
                            saved,
                            self.host,
                            V::U,
                            program,
                            scope,
                        ],
                    )?
                }
            }
            _ => unreachable!(),
        };
        self.remember(|| child.set(body));
        if saved == V::U {
            write::body(h, self.data, h.fixed(body, slots::RUNTIME_STATE))?;
        }
        Ok(body)
    }
}

fn forward(h: &Heap, graph: V, phase: Phase, argument: V) -> R {
    if graph == V::U {
        return Ok(V::U);
    }
    match phase {
        Phase::Execute => execute(h, graph, false),
        Phase::Instant => execute(h, graph, true),
        Phase::End => end(h, graph),
        Phase::Tick => tick(h, graph, argument),
        Phase::Reset => reset(h, graph, argument),
    }
}

/// 同一入口可绑定多个分支；每一项必须按分支序号取得自己的进度。
struct Branch<'a, 'h> {
    context: &'a Context<'h>,
    plan: &'a sequence::BranchPlan<V>,
    probe: V,
    children: &'a RefCell<Vec<V>>,
    argument: V,
}
impl Branch<'_, '_> {
    fn index(&self, key: V) -> Result<usize, V> {
        if key.is_num()
            && key.number().fract() == 0.0
            && key.number() >= 0.0
            && key.number() < self.plan.outputs.len() as f64
        {
            Ok(key.number() as usize)
        } else {
            let h = self.context.h;
            Err(h.error(&format!(
                "invalid graph branch: {}/{}",
                h.string(self.context.id),
                h.string(key)
            )))
        }
    }
    fn restore(&self) -> Result<(), V> {
        let c = self.context;
        let h = c.h;
        let states = read::branches(h, c.data)?;
        let mut cursor = h.local_iter(states)?;
        while let Some((index, _)) = h.local_pair(&mut cursor)? {
            self.get(self.index(index)?)?;
        }
        let active = read::active_branch(h, c.data)?;
        if active != V::NULL && h.table_call(states, "has", &[active])? != V::T {
            return Err(h.error(&format!(
                "missing selected graph branch: {}",
                h.string(c.id)
            )));
        }
        Ok(())
    }
    fn get(&self, index: usize) -> R {
        let child = self.children.borrow().get(index).copied().unwrap_or(V::U);
        if child != V::U {
            return Ok(child);
        }
        let c = self.context;
        let h = c.h;
        let states = read::branches(h, c.data)?;
        let key = V::num(index as f64);
        let state = h.map_value(states, key);
        let child = slots::child(
            h,
            c.graph,
            &[c.id, key, self.plan.outputs[index].entry, state],
        )?;
        c.remember(|| {
            let mut children = self.children.borrow_mut();
            if children.len() <= index {
                children.resize(index + 1, V::U);
            }
            children[index] = child;
        });
        h.table_call(states, "set", &[key, h.fixed(child, slots::RUNTIME_STATE)])?;
        Ok(child)
    }
    fn value(&self, input: V) -> Result<f32, V> {
        let h = self.context.h;
        let context = h.fixed(self.context.host, host::CONTEXT);
        Ok(h.num(values::resolve_action_value_operand(
            h,
            input,
            read::blackboard(h, context)?,
        )?) as f32)
    }
}

impl sequence::Branch for Branch<'_, '_> {
    type Error = V;
    fn kind(&self) -> BranchKind {
        self.plan.kind
    }
    fn count(&self) -> usize {
        self.plan.outputs.len()
    }
    fn active(&self) -> Result<Option<usize>, V> {
        let current = read::active_branch(self.context.h, self.context.data)?;
        if current == V::NULL {
            Ok(None)
        } else {
            self.index(current).map(Some)
        }
    }
    fn select(&self, index: Option<usize>) -> Result<(), V> {
        write::active_branch(
            self.context.h,
            self.context.data,
            index.map_or(V::NULL, |i| V::num(i as f64)),
        )
        .map(drop)
    }
    fn test(&self) -> Result<bool, V> {
        let c = self.context;
        let h = c.h;
        let result = match self.plan.kind {
            BranchKind::Physics => c.physics_cast(self.probe)?,
            BranchKind::IfElse => {
                values::evaluate_branch_condition(h, c.graph, self.plan.input, c.id, V::U)?
            }
            _ => values::evaluate(h, c.graph, self.plan.input, c.id, V::U)?,
        };
        Ok(h.truth(result))
    }
    fn choice(&self) -> Result<f32, V> {
        self.value(self.plan.input)
    }
    fn option(&self, index: usize) -> Result<f32, V> {
        self.value(self.plan.outputs[index].value)
    }
    fn always_next(&self) -> Result<bool, V> {
        Ok(self.plan.always_next)
    }
    fn reset_condition(&self) -> Result<(), V> {
        let c = self.context;
        values::reset_evaluation(c.h, c.graph, self.plan.input, c.id, self.argument, V::U).map(drop)
    }
    fn apply(&self, index: usize, phase: Phase) -> Result<bool, V> {
        let h = self.context.h;
        Ok(h.truth(forward(h, self.get(index)?, phase, self.argument)?))
    }
    fn end_bound(&self) -> Result<(), V> {
        let h = self.context.h;
        let mut cursor = h.local_iter(read::branches(h, self.context.data)?)?;
        while let Some((index, _)) = h.local_pair(&mut cursor)? {
            let child = self.children.borrow()[self.index(index)?];
            end(h, child)?;
        }
        Ok(())
    }
}

// 同一轮内联子图共用根宿主的准入和执行策略。只绑定不可修改的
// 上下文引用，canExecuteAction 本身必须在每次进入动作前重新调用。
#[derive(Clone, Copy)]
struct Scope {
    host: V,
    runtime: V,
    context: V,
    policy_owner: V,
}
impl Scope {
    fn new(h: &Heap, host: V) -> Self {
        if h.known_instance(host, host::LAYOUT) {
            let runtime = h.fixed(host, host::RUNTIME);
            Self {
                host,
                runtime,
                context: h.fixed(host, host::CONTEXT),
                policy_owner: h.fixed(runtime, runtime::SEQUENCE_HOST_STATE),
            }
        } else {
            Self {
                host,
                runtime: V::U,
                context: V::U,
                policy_owner: host,
            }
        }
    }
}

pub(super) fn can_execute(h: &Heap, context: V) -> Result<bool, V> {
    let gate = call::can_execute_action(h, context)?;
    Ok(gate.is_nullish() || gate.invoke(h, context, &[])? != V::F)
}

struct Bound {
    graph: V,
    scope: Scope,
    gate: Scope,
    entry: Rc<step_bridge::Entry>,
}
impl Bound {
    fn context<'a>(&self, h: &'a Heap) -> Context<'a> {
        Context {
            h,
            graph: self.graph,
            host: self.scope.host,
            id: self.entry.id,
            data: self.entry.data,
        }
    }
    fn inline(&self, h: &Heap, create: bool) -> R {
        match &self.entry.node {
            Node::Callbacks(methods) => methods.inline(h, create),
            node => self.context(h).body(node, create),
        }
    }
}

impl sequence::Binding for step_bridge::Host<'_, Bound> {
    fn inline_only(&self) -> bool {
        self.step.entry.node.inline_only()
    }
    fn has_inline(&self) -> bool {
        self.step.entry.node.has_inline()
    }
}

impl step_bridge::Dispatch for Bound {
    fn gate(&self, h: &Heap) -> Option<Result<bool, V>> {
        (self.gate.runtime != V::U).then(|| can_execute(h, self.gate.context))
    }

    fn policy_owner(&self, _: V) -> V {
        self.gate.policy_owner
    }

    fn has_tick(&self, _: &Heap) -> Result<bool, V> {
        Ok(self.entry.node.has_tick())
    }

    fn invoke(&self, h: &Heap, phase: Phase, argument: V) -> R {
        let node = &self.entry.node;
        if let Node::Callbacks(methods) = node {
            return methods.invoke(h, phase, argument);
        }
        if phase == Phase::Tick && !node.has_tick() {
            return Ok(V::U);
        }
        let c = self.context(h);
        match *node {
            Node::Callbacks(_) => unreachable!(),
            Node::Aura(ref binding) => aura::run(c, binding, phase, argument),
            Node::Projectile(instance) => {
                if phase == Phase::Execute {
                    port::projectile_launch_step::try_execute(h, instance, &[])
                } else {
                    Ok(V::U)
                }
            }
            Node::Operation(op) => self.scope.run(h, op, phase, c.data),
            Node::Boundary { step, skills } => self.scope.boundary(h, step, skills, c.data, phase),
            Node::Mark { step, method } => self.scope.mark(h, step, method, phase),
            Node::Continuous { op, interval } => self
                .scope
                .continuous(h, op, c.data, interval, phase, argument),
            Node::HealthFloor {
                op,
                after,
                ref child,
            } => c.floor(self.scope, op, after, child, phase, argument),
            Node::Test(test) => c.test(test, phase, argument),
            Node::Guard { condition, .. } => c.test(Condition::Check(condition), phase, argument),
            Node::Branch {
                ref plan,
                probe,
                ref children,
                ..
            } => {
                let branch = Branch {
                    context: &c,
                    plan,
                    probe,
                    children,
                    argument,
                };
                sequence::branch(&branch, phase).map(V::bool)
            }
            Node::Macro { .. } => {
                let child = c.body(node, matches!(phase, Phase::Execute | Phase::Reset))?;
                forward(h, child, phase, argument)
            }
            Node::Once { child, delayed } => match phase {
                Phase::Execute => sequence::once(
                    delayed,
                    h.truth(read::executed(h, c.data)?),
                    || write::executed(h, c.data, V::T).map(drop),
                    || execute(h, child, true).map(|v| h.truth(v)),
                )
                .map(V::bool),
                Phase::Reset => {
                    if argument != k::AFTER_INSTANT {
                        write::executed(h, c.data, V::F)?;
                    }
                    reset(h, child, argument)
                }
                Phase::End => end(h, child),
                _ => Ok(V::U),
            },
            Node::Targets {
                parameters,
                entry,
                ref bound,
            } => c.loop_targets(parameters, entry, bound, phase, argument),
            Node::Repeat {
                ref rule,
                entry,
                ref child,
            } => Context {
                data: read::repetition(h, c.data)?,
                ..c
            }
            .repeat(rule, entry, child, phase, argument),
            Node::Channel {
                ref rule,
                target,
                entry,
                ref bound,
            } => Context {
                data: read::channeling(h, c.data)?,
                ..c
            }
            .channel(rule, target, entry, bound, phase, argument),
            Node::Jump {
                condition,
                destination,
            } => c.jump(condition, destination, phase, argument),
            Node::Animation {
                parameters,
                ref child,
                ..
            } => c.animation(node, parameters, child, phase, argument),
        }
    }
}

impl Context<'_> {
    fn test(&self, condition: Condition<V>, phase: Phase, argument: V) -> R {
        let h = self.h;
        if !matches!(phase, Phase::Execute | Phase::Reset) {
            return Ok(V::U);
        }
        match condition {
            Condition::Invert => {
                if phase == Phase::Execute {
                    write::result_mode(h, setup::policy(h, self.host)?, k::INVERT_NEXT_RESULT)?;
                }
                Ok(V::T)
            }
            Condition::Check(input) => {
                if phase == Phase::Reset {
                    values::reset_evaluation(h, self.graph, input, self.id, argument, V::U)
                } else {
                    values::evaluate(h, self.graph, input, self.id, V::U)
                }
            }
            Condition::Any(inputs) => {
                for index in 0..h.collection_len(inputs) {
                    let input = h.array_get(inputs, index);
                    let path = h.str(&format!("conditions/{index}"));
                    if phase == Phase::Reset {
                        values::reset_evaluation(h, self.graph, input, self.id, argument, path)?;
                    } else if h.truth(values::evaluate_branch_condition(
                        h, self.graph, input, self.id, path,
                    )?) {
                        return Ok(V::T);
                    }
                }
                Ok(V::F)
            }
        }
    }

    fn target_body(&self, entry: V, bound: &Cell<(V, V)>, target: V) -> R {
        let h = self.h;
        let (previous, child) = bound.get();
        if child != V::U
            && (previous == target
                || (h.truth(previous)
                    && h.truth(target)
                    && h.truth(port::same_runtime_target(h, &[previous, target])?)))
        {
            return Ok(child);
        }
        let host = if h.truth(target) {
            host::with_target(h, self.host, &[target, V::T])?
        } else {
            self.host
        };
        let child = self.make_body(entry, host)?;
        self.remember(|| bound.set((target, child)));
        Ok(child)
    }
    fn loop_targets(
        &self,
        parameters: V,
        entry: V,
        bound: &Cell<(V, V)>,
        phase: Phase,
        argument: V,
    ) -> R {
        let h = self.h;
        let bind = |target| self.target_body(entry, bound, target);
        if phase == Phase::Execute {
            // 复制所有输入后再进入第一个目标。重入可改写原组，不影响本次迭代。
            let group = host::targets(h, self.host, &[parameters])?;
            let mut targets = Vec::with_capacity(h.collection_len(group));
            for index in 0..h.collection_len(group) {
                targets.push(copy(h, h.array_get(group, index))?);
            }
            for target in targets {
                execute(h, bind(target)?, true)?;
            }
            return Ok(V::T);
        }
        if h.truth(read::body(h, self.data)?) {
            forward(h, bind(V::U)?, phase, argument)?;
        }
        Ok(V::U)
    }

    fn jump(&self, condition: V, destination: V, phase: Phase, argument: V) -> R {
        let h = self.h;
        let state = read::jump(h, self.data)?;
        match phase {
            Phase::Reset => {
                write::jumped(h, state, V::F)?;
                write::skip_initial_tick(h, state, V::F)?;
                return values::reset_evaluation(h, self.graph, condition, self.id, argument, V::U);
            }
            Phase::End => return Ok(V::U),
            Phase::Tick if h.truth(read::skip_initial_tick(h, state)?) => {
                write::skip_initial_tick(h, state, V::F)?;
                return Ok(V::U);
            }
            Phase::Execute => {
                write::skip_initial_tick(h, state, V::T)?;
            }
            _ => (),
        }
        if !h.truth(read::jumped(h, state)?)
            && h.truth(values::evaluate_branch_condition(
                h,
                self.graph,
                condition,
                self.id,
                V::U,
            )?)
        {
            let request = read::request_timeline_jump(h, h.fixed(self.host, host::CONTEXT))?;
            if !h.truth(request) {
                return Err(h.error("jumpTimeline requires a timeline host"));
            }
            write::jumped(h, state, V::T)?;
            h.call(request, V::U, &[destination])?;
        }
        Ok(V::T)
    }

    fn animation(
        &self,
        node: &Node,
        parameters: V,
        child: &Cell<V>,
        phase: Phase,
        argument: V,
    ) -> R {
        let h = self.h;
        let data = self.data;
        match phase {
            Phase::Execute => {
                write::active(h, data, V::T)?;
                let duration = h.num(read::duration_seconds(h, parameters)?) as f32;
                let blend = h.num(read::blend_out_seconds(h, parameters)?) as f32;
                write::remaining_seconds(h, data, V::num((duration - blend) as f64))?;
                let input = setup::input_target(h, self.host)?;
                write::target(
                    h,
                    data,
                    if input == V::U {
                        V::NULL
                    } else {
                        copy(h, input)?
                    },
                )?;
                self.remember(|| child.set(V::U));
                return Ok(V::T);
            }
            Phase::Reset => return reset(h, self.body(node, true)?, argument),
            _ => (),
        }
        if !h.truth(read::active(h, data)?) {
            return Ok(V::U);
        }
        let mut remaining = h.num(read::remaining_seconds(h, data)?);
        if phase == Phase::Tick {
            remaining = (remaining - (h.num(argument) as f32 as f64)) as f32 as f64;
            write::remaining_seconds(h, data, V::num(remaining))?;
            if !(remaining <= 0.0) {
                return Ok(V::U);
            }
        }
        write::active(h, data, V::F)?;
        if remaining <= 0.0 || !h.truth(read::execute_on_normal_end_only(h, parameters)?) {
            execute(h, self.body(node, true)?, true)?;
        }
        write::target(h, data, V::NULL)?;
        Ok(V::U)
    }
}

impl ScanClock for Context<'_> {
    type Error = V;
    fn timer(&self) -> Result<f64, V> {
        Ok(self.h.num(read::timer_seconds(self.h, self.data)?))
    }
    fn set_timer(&self, time: f64) -> Result<(), V> {
        write::timer_seconds(self.h, self.data, V::num(time)).map(drop)
    }
    fn frame(&self) -> Result<f64, V> {
        Ok(self.h.num(read::check_frame(self.h, self.data)?))
    }
    fn set_frame(&self, frame: f64) -> Result<(), V> {
        write::check_frame(self.h, self.data, V::num(frame)).map(drop)
    }
    fn count(&self) -> Result<f64, V> {
        Ok(self.h.num(read::scan_count(self.h, self.data)?))
    }
    fn set_count(&self, count: f64) -> Result<(), V> {
        write::scan_count(self.h, self.data, V::num(count)).map(drop)
    }
}

impl Context<'_> {
    fn repeating(&mut self, rule: Rc<Repeat>, entry: V) -> Result<Node, V> {
        let h = self.h;
        self.data(k::REPEAT, "repeat", || {
            Ok(h.record(
                defs::REPEAT,
                &[k::REPEAT, port::create_repeated_action_state(h, &[])?],
            ))
        })?;
        let state = read::repetition(h, self.data)?;
        let child = Cell::new(V::U);
        if read::body(h, state)? != V::NULL {
            Context {
                data: state,
                ..*self
            }
            .repeat_body(&rule, entry, &child)?;
        }
        Ok(Node::Repeat { rule, entry, child })
    }

    fn capture_input(&self) -> Result<(), V> {
        let h = self.h;
        let input = setup::input_target(h, self.host)?;
        write::input_target(
            h,
            self.data,
            if input.is_nullish() {
                V::NULL
            } else {
                copy(h, input)?
            },
        )
        .map(drop)
    }

    fn repeat_body(&self, rule: &Repeat, entry: V, child: &Cell<V>) -> R {
        if child.get() != V::U {
            return Ok(child.get());
        }
        let h = self.h;
        let host = if rule.mode == RepeatMode::TickV2 {
            host::with_saved_input(h, self.host, &[read::input_target(h, self.data)?])?
        } else {
            self.host
        };
        let body = self.make_body(entry, host)?;
        self.remember(|| child.set(body));
        Ok(body)
    }

    fn repeat(&self, rule: &Repeat, entry: V, child: &Cell<V>, phase: Phase, argument: V) -> R {
        let h = self.h;
        let v2 = rule.mode == RepeatMode::TickV2;
        let run = || -> Result<(), V> {
            let existing = child.get();
            let current = self.repeat_body(rule, entry, child)?;
            if rule.persistent {
                if existing != V::U {
                    end(h, existing)?;
                }
                reset(h, current, V::U)?;
                execute(h, current, false)?;
            } else if execute(h, current, true)? != V::T && rule.mode == RepeatMode::Plain {
                return Err(h.error(
                    "repeatEachTick body returned false; repeated short-circuit is not modeled",
                ));
            }
            Ok(())
        };
        match phase {
            Phase::Execute => {
                if v2 {
                    self.capture_input()?;
                    self.remember(|| child.set(V::U));
                }
                write::skip_initial_tick(h, self.data, V::bool(rule.mode == RepeatMode::Plain))?;
                self.set_timer(0.0)?;
                self.set_count(0.0)?;
                self.set_frame(-1.0)?;
                if !v2 {
                    if rule.mode != RepeatMode::Plain {
                        self.next()?;
                    }
                    run()?;
                }
            }
            Phase::Tick => {
                let clock = read::frame(h, setup::operations(h, self.host))?;
                let frame = if clock.is_nullish() {
                    V::U
                } else {
                    h.bind_callback(clock, self.host).invoke(h, &[])?
                };
                if v2 && frame == V::U {
                    return Err(h.error("TickIntervalV2 requires a frame clock"));
                }
                if !v2 && h.truth(read::skip_initial_tick(h, self.data)?) {
                    write::skip_initial_tick(h, self.data, V::F)?;
                } else {
                    rule.tick(self, h.num(argument), h.num(frame), run)?;
                }
            }
            Phase::Reset => {
                if child.get() != V::U {
                    reset(h, child.get(), argument)?;
                }
                if !v2 {
                    port::reset_repeated_action(h, &[self.data])?;
                }
            }
            Phase::End => {
                if v2 {
                    rule.finish(self, run)?;
                    port::reset_repeated_action(h, &[self.data])?;
                }
                if child.get() != V::U {
                    end(h, child.get())?;
                }
                write::input_target(h, self.data, V::NULL)?;
            }
            _ => unreachable!(),
        }
        Ok(V::T)
    }

    fn channel(
        &self,
        rule: &Channel,
        target: V,
        entry: V,
        bound: &Cell<(V, V)>,
        phase: Phase,
        argument: V,
    ) -> R {
        let h = self.h;
        match phase {
            Phase::Execute => {
                port::end_channeling(h, &[self.data])?;
                self.capture_input()?;
                self.set_frame(-1.0)?;
            }
            Phase::End => {
                end(h, self.target_body(entry, bound, V::U)?)?;
                return port::end_channeling(h, &[self.data]);
            }
            Phase::Reset => return reset(h, self.target_body(entry, bound, V::U)?, argument),
            _ => (),
        }
        let clock = read::frame(h, setup::operations(h, self.host))?;
        if !h.truth(clock) {
            return Err(h.error("Channeling requires a frame clock and target resolver"));
        }
        let frame = h.num(h.bind_callback(clock, self.host).invoke(h, &[])?);
        let delta = if phase == Phase::Execute {
            0.0
        } else {
            h.num(argument)
        };
        let count_target = read::channeling_count_target(h, setup::operations(h, self.host))?;
        let normalize = (count_target != V::U).then(|| h.bind_callback(count_target, V::U));
        rule.tick(self, delta, frame, |scan, at| {
            let group =
                host::select_targets(h, self.host, &[target, read::input_target(h, self.data)?])?;
            if self.count()? != scan {
                return Ok(false);
            }
            let mut targets = h.local_iter(group)?;
            while let Some(target) = h.local_next(&mut targets)? {
                if read::kind(h, target)? == k::SPATIAL_POINT {
                    continue;
                }
                let entity = match normalize {
                    Some(resolve) => resolve.invoke(h, &[target])?,
                    None => target,
                };
                let key = port::runtime_target_entity_id(h, &[entity])?;
                if self.count()? != scan {
                    return Ok(false);
                }
                let records = read::targets(h, self.data)?;
                let previous = h.map_value(records, key);
                let (count, last) = if previous.is_nullish() {
                    (0.0, 0.0)
                } else {
                    (
                        h.num(read::count(h, previous)?),
                        h.num(read::last_trigger_time(h, previous)?),
                    )
                };
                if !rule.allows(count, last, at) {
                    continue;
                }
                execute(h, self.target_body(entry, bound, target)?, true)?;
                // 子图可能同步结束本次引导，此时禁止写回记录和继续补轮次。
                if self.count()? != scan {
                    return Ok(false);
                }
                let counter = h.record(defs::COUNTER, &[V::num(count + 1.0), V::num(at)]);
                h.table_call(records, "set", &[key, counter])?;
            }
            Ok(true)
        })?;
        Ok(V::T)
    }
}

struct Graph<'a> {
    h: &'a Heap,
    object: V,
    state: V,
    bindings: V,
    root_state: V,
    scope: Scope,
    owner: Scope,
}

impl<'a> Graph<'a> {
    fn new(h: &'a Heap, object: V, root: V) -> Self {
        let state = h.fixed(object, slots::RUNTIME_STATE);
        let scope = Scope::new(h, h.fixed(object, slots::HOST));
        Self {
            scope,
            h,
            object,
            state,
            bindings: h.fixed(object, slots::BINDINGS),
            root_state: if root == object {
                state
            } else {
                h.fixed(root, slots::RUNTIME_STATE)
            },
            owner: if object == root {
                scope
            } else {
                Scope::new(h, h.fixed(root, slots::HOST))
            },
        }
    }
}

impl<'a> sequence::Sequence for Graph<'a> {
    type Error = V;
    type Node = step_bridge::Host<'a, Bound>;

    fn idle_after_tick(&self) -> bool {
        self.h
            .truth(self.h.fixed(self.object, slots::IDLE_AFTER_TICK))
    }

    fn set_idle_after_tick(&self, idle: bool) {
        if self.idle_after_tick() == idle {
            return;
        }
        self.h
            .write_fixed(self.object, slots::IDLE_AFTER_TICK, V::bool(idle));
    }

    fn closed(&self) -> Result<bool, V> {
        Ok(self.h.truth(read::closed(self.h, self.root_state)?)
            || (self.state != self.root_state && self.h.truth(read::closed(self.h, self.state)?)))
    }

    fn set_closed(&self, closed: bool) -> Result<(), V> {
        write::closed(self.h, self.state, V::bool(closed)).map(drop)
    }

    fn node(&self, index: usize, create: bool) -> Result<Option<Self::Node>, V> {
        let get = || {
            step_bridge::at(self.h, self.bindings, index, self.owner.host, |entry| {
                Bound {
                    scope: self.scope,
                    gate: self.owner,
                    graph: self.object,
                    entry,
                }
            })
        };
        let node = get();
        if node.is_some() || !create {
            return Ok(node);
        }
        let next = self.h.fixed(self.object, slots::NEXT);
        if next == V::NULL {
            return Ok(None);
        }
        slots::bind(self.h, self.object, &[next])?;
        get()
            .map(Some)
            .ok_or_else(|| self.h.error("Missing binding after creating action node"))
    }

    fn inline(&self, node: &Self::Node, create: bool) -> Result<Option<Self>, V> {
        let object = node.step.inline(self.h, create)?;
        Ok(self.h.truth(object).then(|| Self {
            h: self.h,
            object,
            state: self.h.fixed(object, slots::RUNTIME_STATE),
            bindings: self.h.fixed(object, slots::BINDINGS),
            root_state: self.root_state,
            owner: self.owner,
            scope: Scope::new(self.h, self.h.fixed(object, slots::HOST)),
        }))
    }
}

pub(super) fn run(h: &Heap, object: V, args: &[V]) -> R {
    let phase = step_bridge::phase(h, arg(args, 0))?;
    let delta = match arg(args, 1) {
        V::U => 0.0,
        value => h.num(value),
    };
    let reason = step_bridge::reset_reason(h, arg(args, 2))?;
    let root = match arg(args, 3) {
        V::U => object,
        value => value,
    };
    sequence::run(&Graph::new(h, object, root), phase, delta, reason).map(V::bool)
}

/// 无需保存执行器的即时动作也走相同的绑定、准入和清理路径。
pub(super) fn execute_instant(h: &Heap, operations: V, context: V, sequence: V) -> R {
    let runtime = defs::new_runtime(h, &[operations, context])?;
    let graph = runtime::create_sequence(h, runtime, &[sequence])?;
    execute(h, graph, true)
}

pub(super) fn execute(h: &Heap, object: V, instant: bool) -> R {
    let phase = if instant {
        Phase::Instant
    } else {
        Phase::Execute
    };
    sequence::run(&Graph::new(h, object, object), phase, 0.0, None).map(V::bool)
}

pub(super) fn tick(h: &Heap, object: V, delta: V) -> R {
    if !h.truth(h.fixed(object, slots::IDLE_AFTER_TICK)) {
        let delta = if delta == V::U { 0.0 } else { h.num(delta) };
        sequence::run(&Graph::new(h, object, object), Phase::Tick, delta, None)?;
    }
    Ok(V::U)
}

pub(super) fn reset(h: &Heap, object: V, reason: V) -> R {
    sequence::reset(
        &Graph::new(h, object, object),
        step_bridge::reset_reason(h, reason)?,
    )?;
    Ok(V::U)
}

pub(super) fn end(h: &Heap, object: V) -> R {
    sequence::end(&Graph::new(h, object, object))?;
    Ok(V::U)
}
