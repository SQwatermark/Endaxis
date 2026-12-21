//! 对应 BuffOperationExecutor.#createBuffRequest。只编译输入结构；每个接收者、
//! 每次重复都重新取来源、目标组、定义和黑板，包括前次施加同步产生的写入。
use super::*;

fn entry(h: &Heap, object: V) -> Result<Rc<BuffEntry>, V> {
    h.action_programs.requests.resolve(object, || {
        let fields = |source: V| {
            if source.is_nullish() {
                Ok(Vec::new())
            } else {
                h.entries(source)
            }
        };
        let identity = values::string_input_expression(h, read::buff_id(h, object)?)?;
        let numeric = fields(read::blackboard_assignments(h, object)?)?
            .into_iter()
            .map(|(key, operand)| Ok((key, values::number_input(h, operand)?)))
            .collect::<Result<Box<[_]>, V>>()?;
        Ok(Rc::new(BuffEntry {
            identity,
            enhancements: read::keyword_enhancements(h, object)?,
            numeric,
            strings: fields(read::string_blackboard_assignments(h, object)?)?.into_boxed_slice(),
            copies: fields(read::copied_blackboard_assignments(h, object)?)?.into_boxed_slice(),
        }))
    })
}

fn capture<'a>(
    h: &Heap,
    plan: &Application,
    entry: &'a BuffEntry,
    context: V,
    mut groups: V,
) -> Result<(V, Cow<'a, [(V, V)]>), V> {
    if plan.delayed_key == V::U {
        return Ok((groups, Cow::Borrowed(&entry.copies)));
    }
    if !h.truth(context) {
        return Err(h.error("inherited Buff blackboard requires an action context"));
    }
    let map = h.collection_new("Map", &[])?;
    if h.truth(groups) {
        h.copy_map_into(map, read::groups(h, groups)?)?;
    }
    groups = rows::groups(h, map);
    let targets = read::action_input_targets(h, context)?;
    selection::set_runtime_target_group(
        h,
        groups,
        plan.delayed_key,
        if targets.is_nullish() {
            h.array(Vec::new())
        } else {
            targets
        },
    )?;

    // 延迟输入捕获的是本层快照中的键，不能把实体层或之后新写入的键混入。
    let board = read::blackboard(h, context)?;
    let snapshot = call::snapshot(h, board)?.invoke(h, board, &[])?;
    let copied = h.object(&entry.copies);
    for (key, _) in h.entries(snapshot)? {
        if !entry.numeric.iter().any(|(k, _)| *k == key)
            && !entry.strings.iter().any(|(k, _)| *k == key)
            && !h.has_own(copied, key)
        {
            h.define(copied, key, key);
        }
    }
    Ok((groups, Cow::Owned(h.entries(copied)?)))
}

fn buff_id(h: &Heap, identity: V, context: V) -> R {
    let (id, key) = if identity.is_str() {
        (identity, identity)
    } else {
        let key = read::blackboard_key(h, identity)?;
        let result = if context.is_nullish() {
            V::U
        } else {
            let board = read::blackboard(h, context)?;
            if h.known_instance(board, board::LAYOUT) {
                values::get_string(h, board, key)?
            } else {
                call::get_string(h, board)?.invoke(h, board, &[key])?
            }
        };
        (result, key)
    };
    if id == V::U || h.text(h.string_call(id, "trim", &[])?).is_empty() {
        return Err(h.error(&format!(
            "Buff ID '{}' 缺失、为空或不是字符串",
            h.string(key)
        )));
    }
    Ok(id)
}

fn definition(h: &Heap, deps: V, entry: &BuffEntry, context: V, id: V) -> R {
    let resolve = call::resolve_buff_definition(h, deps)?;
    let definition = if resolve.is_nullish() {
        V::U
    } else {
        resolve.invoke(h, deps, &[id])?
    };
    if !entry.identity.is_str() && definition == V::U {
        return Err(h.error(&format!(
            "动态 Buff ID '{}' 在定义目录中不存在",
            h.string(id)
        )));
    }
    let enhancements = entry.enhancements;
    if enhancements.is_nullish() || h.collection_len(enhancements) == 0 {
        return Ok(definition);
    }
    if definition == V::U {
        return Err(h.error(&format!(
            "关键词 Buff '{}' 在定义目录中不存在",
            h.string(id)
        )));
    }
    let previous = read::keyword_enhancements(h, definition)?;
    if !previous.is_nullish() && h.collection_len(previous) > 0 {
        return Err(h.error(&format!(
            "关键词 Buff '{}' 的共享定义已含实例增强规则",
            h.string(id)
        )));
    }
    let mut fields = Fields::default();
    h.extend_fields(&mut fields, definition)?;
    let mut items = Vec::with_capacity(h.collection_len(enhancements));
    for i in 0..h.collection_len(enhancements) {
        if !h.array_has(enhancements, i) {
            items.push(V::HOLE);
            continue;
        }
        let item = h.array_get(enhancements, i);
        items.push(rows::enhancement(
            h,
            read::trigger_buff_ids(h, item)?,
            read::operation(h, item)?,
            k::RATE,
            rows::initial(h, k::RATE),
            values::resolve_action_value_operand(
                h,
                read::value(h, item)?,
                read::blackboard(h, context)?,
            )?,
        ));
    }
    fields.insert(k::KEYWORD_ENHANCEMENTS, h.array(items));
    Ok(h.alloc(Data::from_fields(fields)))
}

fn needs_source(h: &Heap, definition: V) -> Result<bool, V> {
    if definition.is_nullish() {
        return Ok(false);
    }
    let shields = read::shields(h, definition)?;
    if shields.is_nullish() {
        return Ok(false);
    }
    for i in 0..h.collection_len(shields) {
        if !h.array_has(shields, i) {
            continue;
        }
        let value = read::value(h, h.array_get(shields, i))?;
        if value.is_ref()
            && h.contains(k::ATTRIBUTE, value)
            && read::attribute_source(h, value)? == k::BUFF_SOURCE
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn source_target(h: &Heap, deps: V, source: V) -> R {
    let mut target = source;
    if read::get_attribute_value(h, source)? == V::U {
        let owner = read::owner_id(h, source)?;
        let resolve = call::resolve_event_target(h, deps)?;
        target = if resolve.is_nullish() {
            V::U
        } else {
            resolve.invoke(h, deps, &[owner])?
        };
        if target.is_nullish() && owner == read::source_id(h, deps)? {
            target = call::resolve_target(h, deps)?.invoke(h, deps, &[k::CASTER])?;
        }
    }
    if target.is_nullish() || read::get_attribute_value(h, target)? == V::U {
        return Err(h.error(&format!(
            "Buff shield requires source attributes for '{}'",
            h.string(read::owner_id(h, source)?)
        )));
    }
    Ok(target)
}

fn icon_source(h: &Heap, deps: V, icon: V, context: V) -> R {
    if icon.is_nullish() {
        return Ok(V::U);
    }
    let kind = read::kind(h, icon)?;
    if !matches!(
        kind,
        k::ACTION_OWNER_ABILITY_ENTITY | k::ACTION_OWNER_TIMED_MARKER
    ) {
        return Ok(V::U);
    }
    let owner = if context.is_nullish() {
        V::U
    } else {
        read::action_owner_ability_entity(h, context)?
    };
    if owner == V::U {
        return Err(h.error(if kind == k::ACTION_OWNER_ABILITY_ENTITY {
            "AbilityEntity Buff icon duration source requires an AbilityEntity action owner"
        } else {
            "TimedMarker Buff icon duration source requires an AbilityEntity action owner"
        }));
    }
    if kind == k::ACTION_OWNER_ABILITY_ENTITY {
        return port::logical_ability_entity_runtime_id(h, &[read::instance_id(h, owner)?]);
    }
    let resolve = read::resolve_ability_entity_timed_marker_source(h, deps)?;
    if resolve == V::U {
        return Err(h.error("TimedMarker Buff icon duration source runtime is not configured"));
    }
    let marker = read::marker_id(h, icon)?;
    let source = h.call(resolve, V::U, &[owner, marker])?;
    if source == V::U {
        return Err(h.error(&format!(
            "AbilityEntity TimedMarker '{}' is not active",
            h.string(marker)
        )));
    }
    Ok(source)
}

pub(crate) fn request(h: &Heap, object: V, parameters: V, item: V, context: V, source: V) -> R {
    create(
        h,
        object,
        &application(h, parameters)?,
        item,
        context,
        source,
    )
}
pub(super) fn create(h: &Heap, object: V, plan: &Application, item: V, context: V, source: V) -> R {
    let deps = h.fixed(object, executor::DEPENDENCIES);
    let groups = if plan.inherit_groups {
        let reader = if context.is_nullish() {
            V::U
        } else {
            read::target_context(h, context)?
        };
        if reader == V::U {
            return Err(h.error("passTargetGroupsToBuff requires an action target context"));
        }
        if reader.is_nullish() {
            V::U
        } else {
            read::runtime_state(h, reader)?
        }
    } else {
        V::U
    };
    let entry = entry(h, item)?;
    let (groups, copied) = capture(h, plan, &entry, context, groups)?;
    if context == V::U
        && !(entry.numeric.is_empty() && entry.strings.is_empty() && copied.is_empty())
    {
        return Err(h.error("applyBuff runtime values require a combat operation context"));
    }
    let id = buff_id(h, entry.identity, context)?;
    let definition = definition(h, deps, &entry, context, id)?;
    let shield = needs_source(h, definition)?;
    let provider = if shield {
        source_target(h, deps, source)?
    } else {
        source
    };
    let icon = icon_source(h, deps, plan.icon, context)?;
    let mut fields = Fields::with_capacity(12);
    fields.insert(k::BUFF_ID, id);
    if groups != V::U {
        fields.insert(k::INHERITED_TARGET_GROUPS, groups);
    }
    fields.insert(
        k::PART_TRANSFER_INFO,
        port::resolve_operation_part_transfer_info(h, &[context])?,
    );
    let producer = rows::producer(
        h,
        read::source_id(h, deps)?,
        read::source_action_id(h, deps)?,
    );
    fields.insert(
        k::PRODUCED_BY,
        port::operation_producer(h, &[context, producer])?,
    );
    if definition != V::U {
        fields.insert(k::DEFINITION, definition);
    }
    fields.insert(k::SOURCE_ID, read::owner_id(h, source)?);
    let owner = read::definition_owner_id(h, deps)?;
    fields.insert(
        k::DEFINITION_OWNER_ID,
        if owner.is_nullish() {
            read::source_id(h, deps)?
        } else {
            owner
        },
    );
    if (definition == V::U || shield) && !provider.is_nullish() {
        let attribute = read::get_attribute_value(h, provider)?;
        if attribute != V::U {
            fields.insert(
                k::GET_SOURCE_ATTRIBUTE_VALUE,
                h.alloc(Data::Bound(attribute, provider)),
            );
            fields.insert(k::SOURCE_ATTRIBUTE_OWNER_ID, read::owner_id(h, provider)?);
        }
    }
    let action = read::source_action_id(h, deps)?;
    if action != V::U {
        fields.insert(k::SOURCE_ACTION_ID, action);
    }
    assignments(h, &mut fields, context, &entry, &copied)?;
    if plan.inherit_cast && !context.is_nullish() && read::skill_cast_info(h, context)? != V::U {
        fields.insert(k::SKILL_CAST_INFO, read::skill_cast_info(h, context)?);
    }
    if plan.extra {
        fields.insert(k::IS_EXTRA, V::T);
    }
    if icon != V::U {
        fields.insert(k::ICON_DURATION_SOURCE_TARGET_ID, icon);
    }
    Ok(h.alloc(Data::from_fields(fields)))
}
