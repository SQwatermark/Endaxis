//! 对应 ActionGraphExecution、CombatActionSequenceRuntime 及 SequenceGraphHost 的装配。
//! 程序与执行器由所有子图共享，调用标识、节点和延迟条件只在所属图实例中保存。
use super::*;

fn init<const N: usize>(h: &Heap, object: V, fields: [(usize, V); N]) {
    h.write(object, |data| {
        let Data::Record(_, values) = data else {
            unreachable!("action instance")
        };
        debug_assert_eq!(values.len(), N);
        for (slot, value) in fields {
            values[slot] = value;
        }
    });
}

fn default(value: V, fallback: V) -> V {
    if value == V::U {
        fallback
    } else {
        value
    }
}

pub(crate) fn init_runtime(h: &Heap, runtime: V, args: &[V]) -> R {
    let context = arg(args, 1);
    let hooks = match arg(args, 2) {
        V::U => h.object(&[]),
        value => value,
    };
    let state = match arg(args, 5) {
        V::U => port::create_action_sequence_host_state(h, &[])?,
        value => value,
    };
    init(
        h,
        runtime,
        [
            (runtime::OPERATIONS, arg(args, 0)),
            (runtime::CONTEXT, context),
            (runtime::HOOKS, hooks),
            (runtime::SEMANTIC_EVENTS, arg(args, 3)),
            (runtime::OWNER_OPERATOR_ID, arg(args, 4)),
            (runtime::SEQUENCE_HOST_STATE, state),
            (runtime::HOST, V::U),
        ],
    );
    let host = defs::new_host(h, &[runtime, context])?;
    h.write_fixed(runtime, runtime::HOST, host);
    Ok(V::U)
}

/// 追踪器从此处返回给原始 TS 的诊断回调注册分支。
pub(crate) fn init_host(h: &Heap, host: V, args: &[V]) -> R {
    init(
        h,
        host,
        [
            (host::RUNTIME, arg(args, 0)),
            (host::CONTEXT, arg(args, 1)),
            (host::TRACE, V::U),
            (host::OBSERVE_CONDITION, V::U),
        ],
    );
    read::execution_trace(h, operations(h, host))
}

pub(super) fn operations(h: &Heap, host: V) -> V {
    h.fixed(h.fixed(host, host::RUNTIME), runtime::OPERATIONS)
}

pub(super) fn policy(h: &Heap, host: V) -> R {
    let runtime = h.fixed(host, host::RUNTIME);
    read::execution_policy(h, h.fixed(runtime, runtime::SEQUENCE_HOST_STATE))
}

pub(super) fn input_target(h: &Heap, host: V) -> R {
    let input = read::action_input_targets(h, h.fixed(host, host::CONTEXT))?;
    if input.is_nullish() {
        Ok(V::U)
    } else {
        h.get(input, V::num(0.0))
    }
}

pub(crate) fn can_execute_host(h: &Heap, host: V, _: &[V]) -> R {
    can_execute(h, h.fixed(host, host::CONTEXT)).map(V::bool)
}

pub(crate) fn for_context(h: &Heap, host: V, args: &[V]) -> R {
    let context = arg(args, 0);
    if context == h.fixed(host, host::CONTEXT) {
        Ok(host)
    } else {
        defs::new_host(h, &[h.fixed(host, host::RUNTIME), context])
    }
}

fn select_host(h: &Heap, runtime: V, input: V) -> R {
    let context = default(input, h.fixed(runtime, runtime::CONTEXT));
    for_context(h, h.fixed(runtime, runtime::HOST), &[context])
}

pub(crate) fn create_graph_sequence(h: &Heap, runtime: V, args: &[V]) -> R {
    defs::new_graph(
        h,
        &[
            arg(args, 0),
            arg(args, 1),
            arg(args, 2),
            select_host(h, runtime, arg(args, 3))?,
            arg(args, 4),
        ],
    )
}

pub(crate) fn create_sequence(h: &Heap, runtime: V, args: &[V]) -> R {
    let sequence = arg(args, 0);
    let saved = arg(args, 2);
    let mut invocation = if saved.is_nullish() {
        V::U
    } else {
        read::invocation(h, saved)?
    };
    if invocation.is_nullish() {
        let owner = h.fixed(runtime, runtime::SEQUENCE_HOST_STATE);
        let id = h.num(read::next_graph_invocation_id(h, owner)?);
        write::next_graph_invocation_id(h, owner, V::num(id + 1.0))?;
        invocation = h.str(&format!("call:{}", h.number_text(id)));
    }
    defs::new_graph(
        h,
        &[
            read::graph(h, sequence)?,
            read::entry(h, sequence)?,
            invocation,
            select_host(h, runtime, arg(args, 1))?,
            saved,
            read::call_site(h, sequence)?,
        ],
    )
}

pub(crate) fn init_graph(h: &Heap, graph: V, args: &[V]) -> R {
    let program = arg(args, 0);
    let entry = arg(args, 1);
    let invocation = arg(args, 2);
    let owner = arg(args, 3);
    let saved = arg(args, 4);
    let call_site = default(arg(args, 5), invocation);

    if !h.truth(invocation) {
        return Err(h.error("graph execution requires a call-site identity"));
    }
    if entry != V::NULL && h.map_entry(read::nodes(h, program)?, entry).is_none() {
        return Err(h.error(&format!("missing graph entry: {}", h.string(entry))));
    }
    let restoring = h.truth(saved);
    if restoring
        && (!h.eq(read::revision(h, saved)?, read::revision(h, program)?)
            || !h.eq(read::entry(h, saved)?, entry)
            || !h.eq(read::invocation(h, saved)?, invocation)
            || !h.eq(read::call_site(h, saved)?, call_site))
    {
        return Err(h.error("graph checkpoint does not match program or call site"));
    }
    let state = if saved.is_nullish() {
        port::rows::graph_state(
            h,
            read::revision(h, program)?,
            entry,
            invocation,
            call_site,
            V::F,
            h.array(Vec::new()),
        )
    } else {
        saved
    };
    let nodes = if restoring {
        read::nodes(h, state)?
    } else {
        V::U
    };
    let capacity = if restoring {
        h.collection_len(nodes)
    } else {
        0
    };
    let bindings = step_bridge::bindings(h, handlers(h, owner), capacity);
    init(
        h,
        graph,
        [
            (slots::PROGRAM, program),
            (slots::HOST, owner),
            (slots::MACRO, arg(args, 6)),
            (slots::RUNTIME_STATE, state),
            (slots::NEXT, entry),
            (slots::IDLE_AFTER_TICK, V::F),
            (slots::EVALUATIONS, V::U),
            (slots::BINDINGS, bindings),
        ],
    );
    if restoring {
        // 只有整个已执行前缀都通过校验，才能恢复会注册监听器或递归绑定的节点。
        let mut id = entry;
        let mut iter = h.local_iter(nodes)?;
        while let Some(node) = h.local_next(&mut iter)? {
            let node_id = read::id(h, node)?;
            if !h.eq(id, node_id) {
                return Err(h.error(&format!(
                    "checkpoint sequence is out of order: {}",
                    h.string(node_id)
                )));
            }
            if !matches!(
                read::state(h, node)?,
                k::PENDING | k::STARTED | k::TICKING | k::ENDED
            ) {
                return Err(h.error(&format!(
                    "invalid checkpoint node lifecycle: {}",
                    h.string(id)
                )));
            }
            id = read::next(h, h.map_value(read::nodes(h, program)?, id))?;
        }
        let mut iter = h.local_iter(read::nodes(h, state)?)?;
        while let Some(node) = h.local_next(&mut iter)? {
            slots::bind(h, graph, &[read::id(h, node)?, node])?;
        }
    }
    Ok(V::U)
}

pub(crate) fn create_instance(h: &Heap, graph: V, _: &[V]) -> R {
    let state = h.fixed(graph, slots::RUNTIME_STATE);
    defs::new_graph(
        h,
        &[
            h.fixed(graph, slots::PROGRAM),
            read::entry(h, state)?,
            read::invocation(h, state)?,
            h.fixed(graph, slots::HOST),
            V::U,
            read::call_site(h, state)?,
            h.fixed(graph, slots::MACRO),
        ],
    )
}

pub(crate) fn identity(h: &Heap, graph: V, args: &[V]) -> R {
    let id = arg(args, 0);
    let scope = h.fixed(graph, slots::MACRO);
    if !scope.is_nullish() {
        let identities = read::identities(h, scope)?;
        if !identities.is_nullish() {
            let alias = h.get(identities, id)?;
            if !alias.is_nullish() {
                return Ok(alias);
            }
        }
    }
    Ok(id)
}

pub(crate) fn child(h: &Heap, graph: V, args: &[V]) -> R {
    let parent = h.fixed(graph, slots::PROGRAM);
    let program = default(arg(args, 6), parent);
    let scope = if program == parent {
        default(arg(args, 7), h.fixed(graph, slots::MACRO))
    } else {
        V::U
    };
    let state = h.fixed(graph, slots::RUNTIME_STATE);
    let dynamic = arg(args, 5);
    let id = h.encode_uri_component(identity(h, graph, args)?);
    let port = arg(args, 1);
    let path = format!("/{}:{}", h.text(id), h.string(port));
    let mut invocation = h.string(read::invocation(h, state)?);
    invocation.push_str(&path);
    if dynamic != V::U {
        invocation.push('@');
        invocation.push_str(&h.string(dynamic));
    }
    let mut call_site = h.string(read::call_site(h, state)?);
    call_site.push_str(&path);
    defs::new_graph(
        h,
        &[
            program,
            arg(args, 2),
            h.str(&invocation),
            default(arg(args, 4), h.fixed(graph, slots::HOST)),
            arg(args, 3),
            h.str(&call_site),
            scope,
        ],
    )
}

/// 三段身份在内存中可直接比较。切面仍用原 JSON 字符串作键，恢复时沿用之前的调用状态。
pub(crate) fn evaluation(h: &Heap, graph: V, args: &[V]) -> R {
    let input = arg(args, 0);
    let expression = values::condition_input_expression(h, input)?;
    if read::kind(h, expression)? != k::CHECK_ACTION_RESULT
        || read::kind(h, input)? != k::CONDITION_NODE
    {
        return Err(h.error("checkActionResult requires a data node identity"));
    }
    let tuple = [
        identity(h, graph, &[arg(args, 1)])?,
        arg(args, 2),
        read::node_id(h, input)?,
    ];
    step_bridge::evaluation(h, h.fixed(graph, slots::BINDINGS), tuple, || {
        let key = h.json_stringify(h.array(tuple.to_vec()))?;
        let state = h.fixed(graph, slots::RUNTIME_STATE);
        let mut saved = read::evaluations(h, state)?;
        if saved.is_nullish() {
            saved = h.collection_new("Map", &[])?;
            write::evaluations(h, state, saved)?;
        }
        let target = entry(h, read::action(h, expression)?)?;
        let instance = child(
            h,
            graph,
            &[key, V::num(0.0), target, h.map_value(saved, key)],
        )?;
        h.table_call(
            saved,
            "set",
            &[key, h.fixed(instance, slots::RUNTIME_STATE)],
        )?;
        Ok(instance)
    })
}

// 两个只读来源转发给父上下文。普通字段和显式给定的来源保持派生时快照。
// 先排除转发字段，避免为马上会被 getter 覆盖的值构造临时快照。
fn derived(h: &Heap, parent: V) -> R {
    let context = if parent.is_nullish() {
        h.object(&[])
    } else {
        h.rest(parent, &[k::SKILL_CAST_INFO, k::PART_TRANSFER_INFO])?
    };
    let skill = h.function(
        |h, _, parent, _| read::skill_cast_info(h, parent),
        &[],
        parent,
    );
    let part = h.function(
        |h, _, parent, _| read::part_transfer_info(h, parent),
        &[],
        parent,
    );
    h.method(context, k::SKILL_CAST_INFO, skill, "get");
    h.method(context, k::PART_TRANSFER_INFO, part, "get");
    Ok(context)
}

pub(crate) fn inherit(h: &Heap, parent: V, overrides: V) -> R {
    h.spread(derived(h, parent)?, overrides)
}

pub(crate) fn with_target(h: &Heap, host: V, args: &[V]) -> R {
    let target = arg(args, 0);
    let input = if h.truth(arg(args, 1)) {
        Some(port::single_target_list(h, &[target])?)
    } else {
        None
    };
    let context = derived(h, h.fixed(host, host::CONTEXT))?;
    h.define(context, k::CURRENT_TARGET, target);
    if let Some(group) = input {
        h.define(context, k::ACTION_INPUT_TARGETS, group);
    }
    for_context(h, host, &[context])
}

pub(crate) fn with_saved_input(h: &Heap, host: V, args: &[V]) -> R {
    let target = not_null(arg(args, 0));
    let group = port::single_target_list(h, &[target])?;
    let context = derived(h, h.fixed(host, host::CONTEXT))?;
    h.define(context, k::ACTION_INPUT_TARGETS, group);
    h.define(context, k::CURRENT_TARGET, target);
    h.define(context, k::EVENT, V::U);
    for_context(h, host, &[context])
}

fn query(h: &Heap, host: V, selection: V, error: &str) -> R {
    let operations = operations(h, host);
    if !h.truth(read::query_targets(h, operations)?) {
        return Err(h.error(error));
    }
    call::query_targets(h, operations)?.invoke(
        h,
        operations,
        &[selection, h.fixed(host, host::CONTEXT)],
    )
}

pub(crate) fn select_targets(h: &Heap, host: V, args: &[V]) -> R {
    let selection = arg(args, 0);
    match read::kind(h, selection)? {
        k::CONTEXT | k::OWNER | k::SOURCE => {
            port::resolve_direct_action_targets(h, &[selection, h.fixed(host, host::CONTEXT)])
        }
        k::INPUT_TARGET => port::single_target_list(h, &[not_null(arg(args, 1))]),
        _ => query(h, host, selection, "channeling requires a target query"),
    }
}

pub(crate) fn targets(h: &Heap, host: V, args: &[V]) -> R {
    let runtime = h.fixed(host, host::RUNTIME);
    let selection = read::targets(h, arg(args, 0))?;
    let direct = port::resolve_direct_action_targets(
        h,
        &[
            selection,
            h.fixed(host, host::CONTEXT),
            h.fixed(runtime, runtime::OWNER_OPERATOR_ID),
        ],
    )?;
    if direct != V::U {
        return Ok(direct);
    }
    query(h, host, selection, "forEach requires a target query")
}
