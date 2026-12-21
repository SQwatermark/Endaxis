//! CombatOperationHandlers 的绑定。来源不变的节点直接持有执行器，Buff 代理按本次施法选择来源。
use super::action_definitions as defs;
use super::actions_ports::{
    call, combat_action_sequence_runtime as runtime, deferred_combat_action as deferred, keys as k,
    read, sequence_graph_host as host,
};
use super::{arg, values, Data, Heap, Method, R, V};
use crate::{
    battle::{action_step::Phase, actions::Domain},
    step_bridge::{Handler, Handlers},
};

fn handler(h: &Heap, receiver: V) -> Handler {
    let layout = if receiver.is_ref() {
        h.inspect(receiver, |x| match x.data {
            Data::Record(layout, _) if x.fields().is_empty() => layout,
            _ => 0,
        })
    } else {
        0
    };
    Handler { receiver, layout }
}

/// 原始的对象字面量只用于本次绑定。自定义宿主若通过 getter 提供执行器，仍推迟到调用时读取。
pub(super) fn bind(h: &Heap, handlers: V) -> R {
    let fixed = handlers
        .is_ref()
        .then(|| {
            h.inspect(handlers, |x| {
                if x.descriptors || x.prototype.is_ref() {
                    return None;
                }
                let mut slots = [V::U; Domain::COUNT];
                let mut collect = |key, value| {
                    let domain = defs::domain(key);
                    if domain != Domain::Unknown {
                        slots[domain as usize] = value;
                    }
                };
                match &x.data {
                    Data::Record(id, values) => {
                        for (&key, &value) in super::LAYOUTS[*id as usize].iter().zip(values.iter())
                        {
                            if value != V::HOLE {
                                collect(key, value);
                            }
                        }
                    }
                    Data::Plain(_) => (),
                    _ => return None,
                }
                for &(key, value) in x.fields() {
                    collect(key, value);
                }
                Some(slots)
            })
        })
        .flatten();
    let data = match fixed {
        Some(slots) => Handlers::Fixed(slots.map(|receiver| handler(h, receiver))),
        None => Handlers::Dynamic(handlers),
    };
    let env = h.alloc(Data::ActionHandlers(Box::new(data)));
    Ok(h.record(
        defs::HANDLERS,
        &[
            h.function(prepare, &[], env),
            h.function(execute, &[], env),
            h.function(end, &[], env),
            h.function(evaluate, &[], env),
        ],
    ))
}

fn resolve(h: &Heap, env: V, domain: Domain) -> Result<Handler, V> {
    if domain == Domain::Unknown {
        // 未知 kind 仍由实际访问的方法报告缺失的接收者。
        return Ok(Handler::default());
    }
    let source = h.read(env, |data| match data {
        Data::ActionHandlers(bindings) => match **bindings {
            Handlers::Fixed(ref slots) => Ok(slots[domain as usize]),
            Handlers::Dynamic(o) => Err(o),
        },
        _ => Err(env),
    });
    match source {
        Ok(handler) => Ok(handler),
        Err(o) => Ok(handler(h, h.get(o, defs::domain_key(domain))?)),
    }
}

fn handle(h: &Heap, env: V, phase: Phase, args: &[V]) -> R {
    let domain = defs::step_domain(read::kind(h, arg(args, 0))?).unwrap_or(Domain::Unknown);
    defs::run(
        h,
        resolve(h, env, domain)?,
        phase,
        &[arg(args, 0), arg(args, 1), arg(args, 2)],
    )
}

fn prepare(h: &Heap, _: V, env: V, args: &[V]) -> R {
    handle(h, env, Phase::Reset, args)
}
fn execute(h: &Heap, _: V, env: V, args: &[V]) -> R {
    handle(h, env, Phase::Execute, args)
}
fn end(h: &Heap, _: V, env: V, args: &[V]) -> R {
    handle(h, env, Phase::End, args)
}
fn evaluate(h: &Heap, _: V, env: V, args: &[V]) -> R {
    values::dispatch_condition(h, env, arg(args, 0), arg(args, 1))
}

fn environment(h: &Heap, function: V) -> Option<V> {
    if !function.is_ref() {
        return None;
    }
    h.read(function, |d| match d {
        Data::Function(_, _, receiver) if receiver.is_ref() => Some(*receiver),
        _ => None,
    })
}

/// 只有四个入口均来自同一份 bindCombatOperations 结果时才绑定。
/// 宿主覆写和动态访问器保留原始调用规则。
pub(super) fn handler_table(h: &Heap, operations: V) -> Option<V> {
    if !operations.is_ref() {
        return None;
    }
    let functions = h.inspect(operations, |x| {
        if x.descriptors {
            return None;
        }
        if let Data::Record(defs::HANDLERS, ref fields) = x.data {
            return Some([fields[0], fields[1], fields[2], fields[3]]);
        }
        Some([
            x.lookup(k::PREPARE)?,
            x.lookup(k::EXECUTE)?,
            x.lookup(k::END)?,
            x.lookup(k::EVALUATE)?,
        ])
    })?;
    let env = environment(h, functions[1])?;
    if [functions[0], functions[2], functions[3]]
        .iter()
        .any(|f| environment(h, *f) != Some(env))
    {
        return None;
    }
    h.read(env, |data| match data {
        Data::ActionHandlers(handlers) if matches!(**handlers, Handlers::Fixed(_)) => Some(env),
        _ => None,
    })
}

pub(super) fn prebind(h: &Heap, env: V, domain: Domain) -> Handler {
    if env == V::U || domain == Domain::Unknown {
        return Handler::default();
    }
    h.read(env, |data| {
        let Data::ActionHandlers(handlers) = data else {
            unreachable!()
        };
        let Handlers::Fixed(slots) = &**handlers else {
            unreachable!()
        };
        slots[domain as usize]
    })
}

/// DeferredCombatAction 在 prepare、execute、end 中最先被调用的阶段构造一次处理器。
pub(super) fn deferred(h: &Heap, object: V, phase: Phase, args: &[V]) -> R {
    let mut receiver = h.fixed(object, deferred::HANDLER);
    if receiver.is_nullish() {
        receiver = h.call(h.fixed(object, deferred::CREATE), object, &[])?;
        h.write_fixed(object, deferred::HANDLER, receiver);
    }
    let result = defs::run(h, handler(h, receiver), phase, args)?;
    Ok(if phase == Phase::Execute {
        result
    } else {
        V::U
    })
}

fn method(h: &Heap, object: V, phase: Phase) -> Result<Method, V> {
    match phase {
        Phase::Execute => call::execute(h, object),
        Phase::Reset => call::prepare(h, object),
        Phase::End => call::end(h, object),
        _ => unreachable!(),
    }
}

pub(super) fn invoke(h: &Heap, object: V, phase: Phase, args: &[V]) -> R {
    let callback = method(h, object, phase)?;
    if phase != Phase::Execute && callback.is_nullish() {
        return Ok(V::U);
    }
    callback.invoke(h, object, args)
}

fn source(h: &Heap, runtime: V, context: V) -> Result<(V, V), V> {
    let operations = h.fixed(runtime, runtime::OPERATIONS);
    defs::source_handlers(h, operations, context).unwrap_or(Ok((operations, V::U)))
}

pub(super) fn reached(h: &Heap, runtime: V, step: V) -> Result<(), V> {
    let hooks = h.fixed(runtime, runtime::HOOKS);
    let reached = call::step_reached(h, hooks)?;
    if !reached.is_nullish() {
        reached.invoke(h, hooks, &[step])?;
    }
    Ok(())
}

/// 每次执行都先通知 stepReached。回调可能改变来源，不能提前取 Buff 代理当前的处理器。
pub(super) fn run(
    h: &Heap,
    runtime: V,
    context: V,
    phase: Phase,
    args: &[V],
    domain: Domain,
    bound: Handler,
) -> R {
    if phase == Phase::Tick {
        return Ok(V::U);
    }
    if phase == Phase::Execute {
        reached(h, runtime, args[0])?;
    }
    dispatch(h, runtime, context, phase, args, domain, bound)
}

// 持续查询的 tick 复用同一执行器，但不再次通知 stepReached。
pub(super) fn dispatch(
    h: &Heap,
    runtime: V,
    context: V,
    phase: Phase,
    args: &[V],
    domain: Domain,
    bound: Handler,
) -> R {
    if bound.receiver != V::U {
        return defs::run(h, bound, phase, args);
    }
    let (object, env) = source(h, runtime, context)?;
    if env != V::U {
        let domain = if domain == Domain::Unknown {
            defs::step_domain(read::kind(h, args[0])?).unwrap_or(Domain::Unknown)
        } else {
            domain
        };
        return defs::run(h, prebind(h, env, domain), phase, args);
    }
    let callback = method(h, object, phase)?;
    if phase != Phase::Execute && callback.is_nullish() {
        return Ok(V::U);
    }
    if let Method::Dynamic(function) = callback {
        if let Some(env) = environment(h, function) {
            if h.read(env, |d| matches!(d, Data::ActionHandlers(_))) {
                let domain = if domain == Domain::Unknown {
                    defs::step_domain(read::kind(h, args[0])?).unwrap_or(Domain::Unknown)
                } else {
                    domain
                };
                return defs::run(h, resolve(h, env, domain)?, phase, args);
            }
        }
    }
    callback.invoke(h, object, args)
}

pub(super) fn predicate(h: &Heap, env: V, input: V, context: V) -> R {
    let domain = defs::predicate_domain(read::kind(h, input)?);
    defs::predicate(h, resolve(h, env, domain)?, &[input, context])
}

/// 与 SequenceGraphHost.evaluate 一致。条件观察发生在处理器返回之后。
pub(super) fn evaluate_host(h: &Heap, graph: V, host: V, input: V) -> R {
    if !h.known_instance(host, host::LAYOUT) {
        return call::evaluate(h, host)?.invoke(h, host, &[input]);
    }
    let condition = values::condition_input_expression(h, input)?;
    let runtime = h.fixed(host, host::RUNTIME);
    let context = h.fixed(host, host::CONTEXT);
    let bound = super::actions::bound_handlers(h, graph);
    let (object, env) = if bound == V::U {
        source(h, runtime, context)?
    } else {
        (V::U, bound)
    };
    let passed = if env != V::U {
        values::dispatch_condition(h, env, condition, context)?
    } else {
        call::evaluate(h, object)?.invoke(h, object, &[condition, context])?
    };
    let hooks = h.fixed(runtime, runtime::HOOKS);
    let observer = call::condition_evaluated(h, hooks)?;
    if !observer.is_nullish() {
        observer.invoke(h, hooks, &[condition, passed])?;
    }
    Ok(passed)
}
