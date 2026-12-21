//! BuffOperationExecutor 的动作侧逻辑。选择接收者和来源，逐次求黑板，再交给当前目标。
use super::{
    action_buff_definitions as defs,
    action_buffs_ports::{
        self as port, action_blackboard as board, buff_operation_executor as executor, call,
        keys as k, read, rows, target_context_operation_executor as targets, write,
    },
    targets as selection, values, Data, Heap, R, V,
};
use crate::{
    heap::Fields,
    step_bridge::programs::{Application, BuffEntry},
};
use std::{borrow::Cow, rc::Rc};

#[path = "buff_request.rs"]
mod buff_request;
pub(super) use buff_request::request;

/// queryTargets 在宿主装配时由 TargetContextOperationExecutor 绑定；自定义查询保留调用接收者。
fn bound_query(h: &Heap, method: V) -> Option<V> {
    if method.is_ref() {
        let bound = h.read(method, |d| match d {
            Data::Bound(f, owner) => Some((*f, *owner)),
            _ => None,
        });
        if let Some((f, owner)) = bound {
            if h.known_instance(owner, targets::LAYOUT) {
                let prototype = h.inspect(owner, |o| o.prototype);
                if prototype.is_ref()
                    && h.inspect(prototype, |o| o.lookup(k::QUERY_TARGETS) == Some(f))
                {
                    return Some(owner);
                }
            }
        }
    }
    None
}
fn query(h: &Heap, dependencies: V, method: V, input: V, context: V) -> R {
    match bound_query(h, method) {
        Some(owner) => selection::query_targets(h, owner, input, context),
        None => h.call(method, dependencies, &[input, context]),
    }
}

pub(super) fn aura_targets(h: &Heap, object: V, parameters: V, context: V, opening: V) -> R {
    let deps = h.fixed(object, executor::DEPENDENCIES);
    let interaction = read::area_interaction(h, deps)?;
    if !interaction.is_nullish() && read::parameters(h, interaction)? == parameters {
        return call::targets(h, interaction)?.invoke(h, interaction, &[context, opening]);
    }
    let method = read::query_targets(h, deps)?;
    if method == V::U {
        return Err(h.error("Aura requires an action target query context"));
    }
    let selected = query(h, deps, method, read::targets(h, parameters)?, context)?;
    let len = h.collection_len(selected);
    for i in 0..len {
        if h.array_has(selected, i) && read::kind(h, h.array_get(selected, i))? == k::SPATIAL_POINT
        {
            let mut entities = Vec::with_capacity(len - 1);
            for j in 0..len {
                if !h.array_has(selected, j) {
                    continue;
                }
                let target = h.array_get(selected, j);
                if read::kind(h, target)? != k::SPATIAL_POINT {
                    entities.push(target);
                }
            }
            return Ok(h.array(entities));
        }
    }
    Ok(selected)
}

pub(super) fn source(h: &Heap, object: V, parameters: V, context: V) -> R {
    resolve_source(h, object, read::source(h, parameters)?, context)
}

fn resolve_source(h: &Heap, object: V, input: V, context: V) -> R {
    let deps = h.fixed(object, executor::DEPENDENCIES);
    let method = read::query_targets(h, deps)?;
    if context == V::U || method == V::U {
        return Err(h.error("applyBuff requires an action target query context"));
    }
    let first = if let Some(owner) = bound_query(h, method) {
        selection::buff_source(h, owner, input, context)?
    } else {
        let selection = if input.is_nullish() {
            h.record(defs::SOURCE, &[k::SOURCE])
        } else {
            input
        };
        let group = h.call(method, deps, &[selection, context])?;
        port::first_runtime_entity_target(h, &[group])?
    };
    if first == V::U {
        return Ok(V::U);
    }
    let id = port::runtime_target_entity_id(h, &[first])?;
    Ok(if id == V::U {
        V::U
    } else {
        h.record(defs::OWNER, &[id])
    })
}

pub(super) fn target(h: &Heap, object: V, entity: V) -> R {
    if entity == V::U {
        return Err(h.error("currentTarget Buff operation requires a current target"));
    }
    let deps = h.fixed(object, executor::DEPENDENCIES);
    let id = port::runtime_target_entity_id(h, &[entity])?;
    if id == V::U || read::resolve_event_target(h, deps)? == V::U {
        return Err(h.error("Buff Context requires an AbilitySystem target resolver"));
    }
    h.call(read::resolve_event_target(h, deps)?, deps, &[id])
}

fn attachment(h: &Heap, context: V) -> R {
    if context.is_nullish() {
        return Ok(V::U);
    }
    let event = read::event(h, context)?;
    if event == V::U {
        return Ok(V::U);
    }
    for read_event in [defs::physical_event, defs::skill_event] {
        let item = h.call(read_event(h), V::U, &[event])?;
        if !item.is_nullish() {
            let attach = read::attach_buff_to_current_skill(h, read::payload(h, item)?)?;
            if !attach.is_nullish() {
                return Ok(attach);
            }
        }
    }
    Ok(V::U)
}

fn application(h: &Heap, p: V) -> Result<Application, V> {
    h.action_programs.applications.resolve(p, || {
        Ok(Application {
            targets: read::targets(h, p)?,
            source: read::source(h, p)?,
            buffs: read::buffs(h, p)?,
            count: read::count(h, p)?,
            attach_to_skill: read::lifetime_owner(h, p)? == k::CURRENT_CAST_SKILL,
            by_action: read::finish_by_action(h, p)? == V::T,
            child: read::as_child_buff(h, p)? == V::T,
            inherit_groups: h.truth(read::pass_target_groups_to_buff(h, p)?),
            delayed_key: read::delayed_trigger_input_key(h, p)?,
            inherit_cast: h.truth(read::inherit_source_skill_cast_info(h, p)?),
            extra: h.truth(read::is_extra(h, p)?),
            icon: read::icon_duration_source(h, p)?,
        })
    })
}

pub(super) fn apply(h: &Heap, object: V, step: V, context: V, data: V) -> R {
    let parameters = read::parameters(h, step)?;
    if h.contains(k::DEFINITION, parameters) {
        return Err(h.error("applyBuff must reference an owner Buff definition"));
    }
    let plan = application(h, parameters)?;
    let Application {
        attach_to_skill,
        by_action,
        child,
        count,
        ..
    } = plan;
    let attach = attachment(h, context)?;
    let deps = h.fixed(object, executor::DEPENDENCIES);
    if context == V::U || read::query_targets(h, deps)? == V::U {
        return Err(h.error("applyBuff requires an action target query context"));
    }
    // 快照只包含目标引用。上个接收者的回调可能在这里回收下一个接收者的容器。
    let receivers = h.items(query(
        h,
        deps,
        read::query_targets(h, deps)?,
        plan.targets,
        context,
    )?)?;
    let mut add_child = read::add_current_buff_child(h, context)?;
    if add_child.is_nullish() {
        add_child = read::add_ability_child_buff(h, context)?;
    }
    if add_child.is_nullish() {
        add_child = read::attach_buff_to_current_skill(h, context)?;
    }
    if child && add_child == V::U {
        return Err(
            h.error("asChildBuff applyBuff requires a Buff, Ability, or Skill owner context")
        );
    }
    let count = if count == V::U {
        1.0
    } else {
        let value = values::resolve_action_value_operand(h, count, read::blackboard(h, context)?)?;
        if !value.is_num() || !value.number().is_finite() {
            let error = h.error("applyBuff count must be finite");
            h.define(error, k::NAME, k::RANGE_ERROR);
            return Err(error);
        }
        value.number()
    };
    let state = if by_action {
        port::require_operation_state(h, &[data, k::APPLY_BUFF])?
    } else {
        V::U
    };
    if by_action && h.truth(read::active(h, state)?) {
        return Err(h.error("action-duration applyBuff step is already active"));
    }
    let scoped = by_action || child || attach_to_skill;
    let mut references = Vec::new();
    for receiver in receivers {
        if port::runtime_target_entity_id(h, &[receiver])? == V::U {
            continue;
        }
        let available = read::is_entity_available(h, deps)?;
        if !available.is_nullish() && h.call(available, deps, &[receiver])? == V::F {
            continue;
        }
        let target = target(h, object, receiver)?;
        if scoped {
            if read::apply_scoped(h, target)? == V::U {
                return Err(h.error("applyBuff requires a scoped Buff application port"));
            }
        } else if read::apply(h, target)? == V::U {
            return Err(h.error("applyBuff requires a Buff application port"));
        }
        let source = resolve_source(h, object, plan.source, context)?;
        if source == V::U {
            continue;
        }
        // 每个接收者解析一次来源；子 Buff 启动后，下一次请求重新读取 ID 和数值。
        let mut repetition = 0.0;
        while repetition < count {
            let mut entries = h.local_iter(plan.buffs)?;
            while let Some(entry) = h.local_next(&mut entries)? {
                let request = buff_request::create(h, object, &plan, entry, context, source)?;
                if !scoped {
                    call::apply(h, target)?.invoke(h, target, &[request])?;
                    continue;
                }
                let handle = call::apply_scoped(h, target)?.invoke(h, target, &[request])?;
                if handle == V::NULL {
                    continue;
                }
                if by_action {
                    references.push(read::reference(h, handle)?);
                }
                if child {
                    h.call(add_child, V::U, &[handle])?;
                }
                if attach_to_skill {
                    if attach == V::U {
                        return Err(h.error("currentCastSkill Buff lifetime requires a native CastSkillContext attachment port"));
                    }
                    h.call(attach, V::U, &[handle])?;
                }
            }
            repetition += 1.0;
        }
    }
    if by_action {
        let list = read::references(h, state)?;
        h.array_resize(list, 0)?;
        for (i, reference) in references.into_iter().enumerate() {
            h.array_set(list, i, reference)?;
        }
        write::active(h, state, V::T)?;
    }
    Ok(V::T)
}

/// 赋值来源按数值、字符串、复制值的顺序覆盖冲突键。先完成所有数值读取，再按相同顺序计算附加说明。
fn assignments(
    h: &Heap,
    fields: &mut Fields,
    context: V,
    entry: &BuffEntry,
    copied: &[(V, V)],
) -> Result<(), V> {
    let numeric = &*entry.numeric;
    let text = &*entry.strings;
    let mut values = Fields::with_capacity(numeric.len());
    for &(key, operand) in numeric {
        values.insert(
            key,
            values::read_operand(h, operand, read::blackboard(h, context)?)?,
        );
    }
    for &(key, value) in text {
        values.insert(key, value);
    }
    for &(key, source) in copied {
        let board = read::blackboard(h, context)?;
        let value = if h.known_instance(board, board::LAYOUT) {
            values::get_value(h, board, source)?
        } else {
            call::get_value(h, board)?.invoke(h, board, &[source])?
        };
        if value == V::U {
            return Err(h.error(&format!(
                "action blackboard value '{}' is missing",
                h.string(source)
            )));
        }
        values.insert(key, value);
    }
    let len = values.entries().len();
    fields.insert(k::BLACKBOARD_VALUES, h.alloc(Data::from_fields(values)));
    if context == V::U || (numeric.is_empty() && copied.is_empty()) {
        return Ok(());
    }
    for field in [
        k::BLACKBOARD_ARTS_INTENSITY_FACTORS,
        k::BLACKBOARD_VALUE_CALCULATIONS,
    ] {
        let mut details = Fields::with_capacity(len);
        let read = |key| -> R {
            if key == V::U {
                return Ok(V::U);
            }
            let board = read::blackboard(h, context)?;
            let direct = h.known_instance(board, board::LAYOUT);
            match (field, direct) {
                (k::BLACKBOARD_ARTS_INTENSITY_FACTORS, true) => {
                    values::get_arts_intensity_factor(h, board, key)
                }
                (k::BLACKBOARD_ARTS_INTENSITY_FACTORS, false) => {
                    call::get_arts_intensity_factor(h, board)?.invoke(h, board, &[key])
                }
                (_, true) => values::get_value_calculation(h, board, key),
                (_, false) => call::get_value_calculation(h, board)?.invoke(h, board, &[key]),
            }
        };
        for &(key, operand) in numeric {
            details.insert(key, read(operand.key())?);
        }
        for &(key, _) in text {
            details.insert(key, V::U);
        }
        for &(key, source) in copied {
            details.insert(key, read(source)?);
        }
        let filtered: Vec<_> = details
            .entries()
            .iter()
            .copied()
            .filter(|&(_, value)| value != V::U)
            .collect();
        if !filtered.is_empty() {
            fields.insert(field, h.from_fields(filtered, false));
        }
    }
    Ok(())
}
