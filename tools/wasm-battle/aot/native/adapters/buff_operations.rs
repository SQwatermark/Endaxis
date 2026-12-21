//! attachBuffLifecycleSequences.runtimeFor 的来源绑定。完整运行时只装配一次，
//! 按键事件、点燃和投射物可以在同一个 Buff 中换用不同的技能来源。
use super::{
    buff_operations_ports::{
        action_graph_execution as graph, buff_action_sequences as group,
        buff_scheduled_sequence_action as scheduled, call,
        combat_action_sequence_runtime as runtime,
        composite_buff_during_enable_action as composite, read, runtime_target_context,
        timeline_action_processor as timeline, write,
    },
    buffs_ports::combat_buff as buff,
    *,
};
use crate::{
    battle::action_step::Phase,
    buff_tick::{Actions, OperationSource, Operations},
};
use std::rc::Rc;

/// 固定的动作顺序由工厂签名校验。技能槽替换的 tick 为空，启用和结束仍使用原有动作。
pub(super) fn bind_actions(
    h: &Heap,
    owner: V,
    periodic: bool,
    during_enable: bool,
) -> Result<Actions, V> {
    let mut plan = Actions::default();
    if periodic {
        let actions = read::actions(h, h.fixed(owner, buff::DEFINITION))?;
        if !actions.is_nullish() {
            let trigger = call::trigger(h, actions)?;
            if !trigger.is_nullish() {
                plan.periodic = Some(trigger.bind(h, actions));
            }
        }
    }
    if during_enable {
        let action = h.fixed(owner, buff::DURING_ENABLE_ACTION);
        if h.known_instance(action, composite::LAYOUT) {
            let list = h.fixed(action, composite::ACTIONS);
            for i in 0..h.collection_len(list) {
                let item = h.array_get(list, i);
                if h.known_instance(item, scheduled::LAYOUT) {
                    plan.scheduled = item;
                }
            }
        } else {
            plan.external = Some(call::tick(h, action)?.bind(h, action));
        }
    }
    Ok(plan)
}

/// attachBuffLifecycleSequences 中仅以 Buff 为键的运行时引用。切面只保存图进度。
#[derive(Clone, Copy)]
pub(super) enum Slot {
    Runtime,
    PartTransfer,
    Registrations,
    Affixes,
    Enabled,
    Triggered,
}

impl Slot {
    fn cell(self, plan: &Actions) -> &std::cell::Cell<V> {
        match self {
            Self::Runtime => &plan.runtime,
            Self::PartTransfer => &plan.part_transfer,
            Self::Registrations => &plan.registrations,
            Self::Affixes => &plan.affixes,
            Self::Enabled => &plan.enabled,
            Self::Triggered => &plan.triggered,
        }
    }
    pub fn get(self, h: &Heap, owner: V) -> V {
        let handle = h.fixed(owner, buff::TICK_HOST);
        if handle == V::U {
            return V::U;
        }
        h.read(handle, |data| {
            let Data::TickBinding(binding) = data else {
                unreachable!()
            };
            binding
                .actions
                .as_deref()
                .map_or(V::U, |plan| self.cell(plan).get())
        })
    }
    pub fn put(self, h: &Heap, owner: V, value: V) -> R {
        // 经过所有者的写屏障，保留重入时对当前绑定的修改。
        h.write(super::buffs::handle(h, owner)?, |data| {
            let Data::TickBinding(binding) = data else {
                unreachable!()
            };
            if value != V::U || binding.actions.is_some() {
                self.cell(binding.actions.get_or_insert_with(Rc::default))
                    .set(value);
            }
        });
        Ok(V::U)
    }
}

pub(super) fn trigger(h: &Heap, owner: V, actions: &Actions) -> R {
    let prepared = actions.triggered.get();
    if prepared != V::U {
        return apply_sequences(h, prepared, graph::execute_instant, &[]);
    }
    if let Some(callback) = actions.periodic {
        return callback.invoke(h, &[owner]);
    }
    Ok(V::U)
}

pub(super) fn advance_actions(h: &Heap, owner: V, actions: &Actions, elapsed: V) -> R {
    let active = actions.enabled.get();
    if active != V::U {
        apply_sequences(h, active, graph::tick, &[elapsed])?;
    }
    if actions.scheduled != V::U {
        tick_scheduled(h, actions.scheduled, elapsed)?;
    }
    if let Some(tick) = actions.external {
        tick.invoke(h, &[elapsed, owner])?;
    }
    Ok(V::U)
}

pub(super) fn tick_scheduled(h: &Heap, action: V, elapsed: V) -> R {
    let timeline = h.fixed(action, scheduled::TIMELINE);
    if timeline == V::NULL || timeline::is_complete(h, timeline, &[])? == V::T {
        return Ok(V::U);
    }
    let state = h.fixed(action, scheduled::STATE);
    let frame =
        V::num(h.num(read::passed_frames(h, state)?) + h.num(elapsed) * crate::battle::frame::FPS);
    write::passed_frames(h, state, frame)?;
    timeline::tick(h, timeline, &[frame, elapsed])?;
    Ok(V::U)
}

pub(super) fn tick_enabled(h: &Heap, owner: V, elapsed: V) -> R {
    let active = Slot::Enabled.get(h, owner);
    if active == V::U {
        return Ok(V::U);
    }
    apply_sequences(h, active, graph::tick, &[elapsed])
}

pub(super) fn tick_composite(h: &Heap, owner: V, elapsed: V) -> R {
    let binding = super::buffs::instance(h, owner, ()).binding;
    if let Some(actions) = binding.actions {
        advance_actions(h, owner, &actions, elapsed)?;
    }
    Ok(V::U)
}

fn bind_source(
    h: &Heap,
    resolve: Callback,
    owner: V,
    source: V,
    cast: V,
) -> Result<OperationSource, V> {
    let executor = resolve.invoke(h, &[owner, source, cast])?;
    let optional = |method: Method| (!method.is_nullish()).then(|| method.bind(h, executor));
    Ok(OperationSource {
        source,
        cast,
        executor,
        handlers: super::operations::handler_table(h, executor).unwrap_or(V::U),
        execute: call::execute(h, executor)?.bind(h, executor),
        evaluate: call::evaluate(h, executor)?.bind(h, executor),
        prepare: optional(call::prepare(h, executor)?),
        end: optional(call::end(h, executor)?),
    })
}

pub(super) fn new(h: &Heap, owner: V, resolver: V) -> Result<(V, V), V> {
    let resolve = h.bind_callback(resolver, V::U);
    let source = h.fixed(owner, buff::SOURCE_ID);
    let cast = read::skill_cast_info(h, h.fixed(owner, buff::STATE))?;
    let current = bind_source(h, resolve, owner, source, cast)?;
    let initial = current.executor;
    let operations = h.alloc(Data::BuffOperations(Box::new(Operations {
        buff: owner,
        resolve,
        current,
    })));
    Ok((operations, initial))
}

fn dispatch<T>(
    h: &Heap,
    proxy: V,
    context: V,
    take: impl Fn(&OperationSource) -> T,
) -> Result<T, V> {
    let owner = h.read(proxy, |data| {
        let Data::BuffOperations(binding) = data else {
            unreachable!()
        };
        binding.buff
    });
    let source_id = if context.is_nullish() {
        V::U
    } else {
        read::action_source_id(h, context)?
    };
    let source = if source_id.is_nullish() {
        h.fixed(owner, buff::SOURCE_ID)
    } else {
        source_id
    };
    let cast = if source_id == V::U {
        read::skill_cast_info(h, h.fixed(owner, buff::STATE))?
    } else {
        let info = read::skill_cast_info(h, context)?;
        if info.is_nullish() {
            V::NULL
        } else {
            info
        }
    };
    // 上下文中的施法信息可为实时 getter。读完再检查当前绑定，调用解析器时不持有堆借用。
    let resolve = match h.read(proxy, |data| {
        let Data::BuffOperations(binding) = data else {
            unreachable!()
        };
        if binding.current.source == source && binding.current.cast == cast {
            Ok(take(&binding.current))
        } else {
            Err(binding.resolve)
        }
    }) {
        Ok(callback) => return Ok(callback),
        Err(resolve) => resolve,
    };
    let next = bind_source(h, resolve, owner, source, cast)?;
    let value = take(&next);
    h.write(proxy, |data| {
        let Data::BuffOperations(binding) = data else {
            unreachable!()
        };
        binding.current = next;
    });
    Ok(value)
}

/// OperationStep 先解析本次来源，再调用对应的动作执行器。
pub(super) fn source_handlers(h: &Heap, operations: V, context: V) -> Option<Result<(V, V), V>> {
    if !operations.is_ref() || !h.read(operations, |d| matches!(d, Data::BuffOperations(_))) {
        return None;
    }
    Some(dispatch(h, operations, context, |binding| {
        (binding.executor, binding.handlers)
    }))
}

fn invoke(h: &Heap, proxy: V, phase: Phase, args: &[V]) -> R {
    let callback = dispatch(h, proxy, arg(args, 1), |binding| match phase {
        Phase::Reset => binding.prepare,
        Phase::Execute => Some(binding.execute),
        Phase::End => binding.end,
        _ => unreachable!(),
    })?;
    match callback {
        Some(callback) => callback.invoke(h, &[arg(args, 0), arg(args, 1), arg(args, 2)]),
        None => Ok(V::U),
    }
}

pub(super) fn prepare(h: &Heap, _: V, proxy: V, args: &[V]) -> R {
    invoke(h, proxy, Phase::Reset, args)
}
pub(super) fn execute(h: &Heap, _: V, proxy: V, args: &[V]) -> R {
    invoke(h, proxy, Phase::Execute, args)
}
pub(super) fn end(h: &Heap, _: V, proxy: V, args: &[V]) -> R {
    invoke(h, proxy, Phase::End, args)
}
pub(super) fn evaluate(h: &Heap, _: V, proxy: V, args: &[V]) -> R {
    dispatch(h, proxy, arg(args, 1), |binding| binding.evaluate)?
        .invoke(h, &[arg(args, 0), arg(args, 1)])
}

/// 投射物在发射时取得实际执行器。换绑后，已发射投射物仍持有旧的执行器。
pub(super) fn operations_for(h: &Heap, _: V, proxy: V, args: &[V]) -> R {
    dispatch(h, proxy, arg(args, 0), |binding| binding.executor)
}

/// 嵌套的事件响应共享动作宿主。外层四个引用随调用保留在栈上，异常也按原顺序恢复。
pub(super) fn with_response(
    h: &Heap,
    context: V,
    event: V,
    targets: V,
    execute: impl FnOnce() -> R,
) -> R {
    let previous_event = read::event(h, context)?;
    let previous_finish = read::buff_finish_context(h, context)?;
    let previous_context = read::target_context(h, context)?;
    let previous_inputs = read::action_input_targets(h, context)?;
    let target = if previous_context.is_nullish() {
        runtime_target_context::new(h, &[])?
    } else {
        previous_context
    };
    let result = (|| {
        write::event(h, context, event)?;
        write::buff_finish_context(h, context, V::U)?;
        let input = if targets.is_nullish() {
            V::U
        } else {
            read::input_target(h, targets)?
        };
        let inputs = if input.is_nullish() {
            vec![]
        } else {
            vec![input]
        };
        write::action_input_targets(h, context, h.array(inputs))?;
        write::target_context(h, context, target)?;
        let trigger = if targets.is_nullish() {
            V::U
        } else {
            read::trigger_target(h, targets)?
        };
        super::events::with_trigger(h, target, trigger, execute)
    })();
    write::event(h, context, previous_event)?;
    write::buff_finish_context(h, context, previous_finish)?;
    write::target_context(h, context, previous_context)?;
    write::action_input_targets(h, context, previous_inputs)?;
    result
}

pub(super) fn respond(h: &Heap, owner: V, context: V, sequence: V, event: V, targets: V) -> R {
    if !super::buffs::instance(h, owner, ()).lifecycle(|state| state.finished) {
        with_response(h, context, event, targets, || {
            graph::execute_instant(h, sequence, &[])
        })?;
    }
    Ok(V::U)
}

/// 先绑定所有图，再保存各图的原始状态引用。恢复时不会重置已执行的序列。
fn create_graphs(
    h: &Heap,
    runtime: V,
    definitions: V,
    context: V,
    saved: V,
) -> Result<(Vec<V>, V), V> {
    let count = h.collection_len(definitions);
    let mut actions = Vec::with_capacity(count);
    for i in 0..count {
        if !h.array_has(definitions, i) {
            actions.push(V::HOLE);
            continue;
        }
        let state = if saved.is_nullish() {
            V::U
        } else {
            h.array_get(saved, i)
        };
        actions.push(runtime::create_sequence(
            h,
            runtime,
            &[h.array_get(definitions, i), context, state],
        )?);
    }
    let states = actions
        .iter()
        .map(|&item| {
            if item == V::HOLE {
                V::HOLE
            } else {
                h.fixed(item, graph::RUNTIME_STATE)
            }
        })
        .collect();
    Ok((actions, h.array(states)))
}

pub(super) fn bind_sequences(
    h: &Heap,
    owner: V,
    runtime: V,
    definitions: V,
    context: V,
    saved: V,
) -> R {
    let (actions, states) = create_graphs(h, runtime, definitions, context, saved)?;
    h.write_fixed(owner, group::SEQUENCES, h.array(actions));
    h.write_fixed(owner, group::RUNTIME_STATE, states);
    Ok(V::U)
}

pub(super) fn execute_lifecycle(
    h: &Heap,
    states: V,
    key: V,
    runtime: V,
    definitions: V,
    context: V,
) -> R {
    let saved = h.map_value(states, key);
    if saved != V::U && h.collection_len(saved) != h.collection_len(definitions) {
        return Err(h.error("saved Buff lifecycle sequence count does not match"));
    }
    let (graphs, progress) = create_graphs(h, runtime, definitions, context, saved)?;
    h.table_call(states, "set", &[key, progress])?;
    for graph in graphs {
        if graph == V::HOLE {
            return Err(h.error("missing Buff lifecycle sequence"));
        }
        graph::execute_instant(h, graph, &[])?;
    }
    Ok(V::U)
}

#[inline]
pub(super) fn apply_sequences(
    h: &Heap,
    owner: V,
    invoke: fn(&Heap, V, &[V]) -> R,
    args: &[V],
) -> R {
    let items = h.fixed(owner, group::SEQUENCES);
    let mut index = 0;
    while index < h.collection_len(items) {
        let item = h.array_get(items, index);
        if item == V::U {
            return Err(h.error("missing Buff lifecycle sequence"));
        }
        invoke(h, item, args)?;
        index += 1;
    }
    Ok(V::U)
}
