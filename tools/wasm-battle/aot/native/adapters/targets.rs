//! 目标查询只从当前上下文及已装配的目录取候选，目标的身份和组内次序由领域规则决定。
use super::target_layouts as layout;
use super::targets_ports::{
    self as port, call, combat_runtime_assembly as runtime, combat_skill_programs as programs,
    keys as k, logical_ability_entity_runtime as entities, read,
    runtime_target_context as context_slots, target_context_operation_executor as executor, write,
};
use crate::battle::targets::{
    self as rules, Faction, InvalidIdentity, Mark, Part, Selection, Target,
};
use crate::{rule_bridge, Callback, Data, Heap, R, V};

fn range_error(h: &Heap, text: &str) -> V {
    let error = h.error(text);
    h.define(error, k::NAME, k::RANGE_ERROR);
    error
}

fn empty(h: &Heap) -> V {
    h.array(Vec::new())
}

fn one(h: &Heap, target: V) -> V {
    if target == V::U {
        empty(h)
    } else {
        h.array(vec![target])
    }
}

fn list(h: &Heap, items: V) -> impl Iterator<Item = V> + Clone + '_ {
    (0..h.collection_len(items)).filter_map(move |i| {
        let item = h.array_get(items, i);
        (item != V::U || h.array_has(items, i)).then_some(item)
    })
}

fn filter(h: &Heap, items: V, mut keep: impl FnMut(V) -> Result<bool, V>) -> R {
    let mut out = Vec::new();
    for item in list(h, items) {
        if keep(item)? {
            out.push(item);
        }
    }
    Ok(h.array(out))
}

fn callback(h: &Heap, receiver: V, value: V, message: &str) -> Result<Callback, V> {
    if !h.truth(value) {
        return Err(h.error(message));
    }
    Ok(h.bind_callback(value, receiver))
}

fn entity(h: &Heap, target: Target<V>) -> V {
    match target {
        Target::God => h.record(layout::GOD, &[k::GOD_ENTITY]),
        Target::Operator(id) => h.record(layout::OPERATOR, &[k::OPERATOR, id]),
        Target::Enemy(id) => h.record(layout::ENEMY, &[k::ENEMY, id]),
        Target::Ability(id) => h.record(layout::ABILITY, &[k::ABILITY_ENTITY, V::num(id)]),
        Target::Point(id) => h.record(layout::POINT, &[k::SPATIAL_POINT, V::num(id)]),
    }
}

fn identity(h: &Heap, target: V) -> Result<Target<V>, V> {
    if let Some((layout, id)) = target_fields(h, target) {
        return Ok(match layout {
            layout::GOD => Target::God,
            layout::OPERATOR => Target::Operator(id),
            layout::ENEMY => Target::Enemy(id),
            layout::ABILITY => Target::Ability(h.num(id)),
            layout::POINT => Target::Point(h.num(id)),
            _ => unreachable!(),
        });
    }
    Ok(match read::kind(h, target)? {
        k::GOD_ENTITY => Target::God,
        k::OPERATOR => Target::Operator(read::operator_id(h, target)?),
        k::ENEMY => Target::Enemy(read::enemy_id(h, target)?),
        k::ABILITY_ENTITY => Target::Ability(h.num(read::instance_id(h, target)?)),
        k::SPATIAL_POINT => Target::Point(h.num(read::point_id(h, target)?)),
        _ => return Err(h.error("Invalid combat target")),
    })
}

pub(super) fn has_enemy_prefix(h: &Heap, id: V) -> R {
    if !id.is_str() {
        return Err(h.error("Expected an entity id"));
    }
    Ok(V::bool(rules::enemy_prefix(&h.text(id))))
}

pub(super) fn is_enemy_instance_id(h: &Heap, id: V) -> R {
    if !id.is_str() {
        return Err(h.error("Expected an enemy id"));
    }
    Ok(V::bool(rules::valid_enemy(&h.text(id))))
}

pub(super) fn logical_ability_entity_runtime_id(h: &Heap, id: V) -> R {
    if !id.is_num() || !rules::valid_count(id.number()) || id.number() <= 0.0 {
        return Err(range_error(
            h,
            "AbilityEntity instance id must be a positive integer",
        ));
    }
    Ok(h.str(&format!("ability-entity:{}", id.number() as u64)))
}

pub(super) fn runtime_target_from_entity_id(h: &Heap, id: V) -> R {
    if !id.is_str() {
        return Err(h.error("Expected an entity id"));
    }
    match rules::decode(id, &h.text(id)) {
        Ok(target) => Ok(entity(h, target)),
        Err(InvalidIdentity::EmptyEnemy) => {
            Err(h.error("enemy instance identity must not be empty"))
        }
        Err(InvalidIdentity::InvalidAbility) => {
            Err(range_error(h, "invalid ability entity identity"))
        }
    }
}

pub(super) fn runtime_target_entity_id(h: &Heap, target: V) -> R {
    match identity(h, target)? {
        Target::Operator(id) => Ok(id),
        Target::Enemy(id) if !h.truth(id) => {
            Err(h.error("enemy instance identity must not be empty"))
        }
        Target::Enemy(id) => Ok(id),
        Target::God => Ok(h.str("god-entity")),
        Target::Ability(id) => logical_ability_entity_runtime_id(h, V::num(id)),
        Target::Point(_) => Ok(V::U),
    }
}

pub(super) fn first_runtime_entity_target(h: &Heap, group: V) -> R {
    for item in list(h, group) {
        if read::kind(h, item)? != k::SPATIAL_POINT {
            return Ok(item);
        }
    }
    Ok(V::U)
}

pub(super) fn single_target_list(h: &Heap, target: V) -> R {
    Ok(if target.is_nullish() {
        empty(h)
    } else {
        one(h, target)
    })
}

pub(super) fn same_runtime_target(h: &Heap, a: V, b: V) -> R {
    Ok(V::bool(identity(h, a)? == identity(h, b)?))
}

pub(super) fn includes_runtime_target(h: &Heap, group: V, target: V) -> R {
    let id = identity(h, target)?;
    for item in list(h, group) {
        if identity(h, item)? == id {
            return Ok(V::T);
        }
    }
    Ok(V::F)
}

// kind 必须与布局同时匹配。其他 {kind,...} 记录和带附加字段的引用仍按完整对象处理。
fn target_fields(h: &Heap, target: V) -> Option<(u16, V)> {
    if !target.is_ref() {
        return None;
    }
    h.inspect(target, |o| {
        let Data::Record(layout, slots) = &o.data else {
            return None;
        };
        if !o.fields().is_empty() || o.descriptors {
            return None;
        }
        match (*layout, *slots.first()?) {
            (layout::GOD, k::GOD_ENTITY) => Some((*layout, V::U)),
            (layout::ENEMY, k::ENEMY)
            | (layout::OPERATOR, k::OPERATOR)
            | (layout::POINT, k::SPATIAL_POINT)
            | (layout::ABILITY, k::ABILITY_ENTITY)
                if slots[1] != V::HOLE =>
            {
                Some((*layout, slots[1]))
            }
            _ => None,
        }
    })
}

fn copy_target(h: &Heap, item: V) -> R {
    Ok(match target_fields(h, item) {
        Some((layout::GOD, _)) => h.record(layout::GOD, &[k::GOD_ENTITY]),
        Some((layout::ENEMY, id)) => h.record(layout::ENEMY, &[k::ENEMY, id]),
        Some((layout::OPERATOR, id)) => h.record(layout::OPERATOR, &[k::OPERATOR, id]),
        Some((layout::ABILITY, id)) => h.record(layout::ABILITY, &[k::ABILITY_ENTITY, id]),
        Some((layout::POINT, id)) => h.record(layout::POINT, &[k::SPATIAL_POINT, id]),
        _ => h.spread(h.object(&[]), item)?,
    })
}

fn clone_group(h: &Heap, group: V, freeze: bool) -> R {
    let mut items = Vec::with_capacity(h.collection_len(group));
    for item in list(h, group) {
        let copy = copy_target(h, item)?;
        items.push(if freeze { h.freeze(copy) } else { copy });
    }
    let array = h.array(items);
    Ok(if freeze { h.freeze(array) } else { array })
}

pub(super) fn set_runtime_target_group(h: &Heap, state: V, key: V, targets: V) -> R {
    if key.is_str() && h.text(key).is_empty() {
        return Err(h.error("target context key must not be empty"));
    }
    h.table_call(
        read::groups(h, state)?,
        "set",
        &[key, clone_group(h, targets, true)?],
    )?;
    Ok(V::U)
}

pub(super) fn set(h: &Heap, object: V, key: V, targets: V) -> R {
    set_runtime_target_group(
        h,
        h.fixed(object, context_slots::RUNTIME_STATE),
        key,
        targets,
    )
}

pub(super) fn set_single(h: &Heap, object: V, key: V, target: V) -> R {
    if !h.known_instance(object, context_slots::LAYOUT) {
        return call::set(h, object)?.invoke(h, object, &[key, h.array(vec![target])]);
    }
    if key.is_str() && h.text(key).is_empty() {
        return Err(h.error("target context key must not be empty"));
    }
    let groups = read::groups(h, h.fixed(object, context_slots::RUNTIME_STATE))?;
    let targets = h.freeze(h.array(vec![h.freeze(copy_target(h, target)?)]));
    h.table_call(groups, "set", &[key, targets])?;
    Ok(V::U)
}

pub(super) fn get_optional(h: &Heap, object: V, key: V) -> R {
    let state = h.fixed(object, context_slots::RUNTIME_STATE);
    Ok(h.map_value(read::groups(h, state)?, key))
}

fn lookup_group(h: &Heap, object: V, key: V) -> R {
    if h.known_instance(object, context_slots::LAYOUT) {
        get_optional(h, object, key)
    } else {
        call::get_optional(h, object)?.invoke(h, object, &[key])
    }
}

pub(super) fn with_trigger(h: &Heap, object: V, target: V, execute: V) -> R {
    let groups = read::groups(h, h.fixed(object, context_slots::RUNTIME_STATE))?;
    let previous = h.map_value(groups, k::TRIGGER);
    if target.is_nullish() {
        h.table_call(groups, "delete", &[k::TRIGGER])?;
    } else if h.known_instance(object, context_slots::LAYOUT) {
        set_single(h, object, k::TRIGGER, target)?;
    } else {
        call::set_single(h, object)?.invoke(h, object, &[k::TRIGGER, target])?;
    }
    let result = h.call(execute, V::U, &[]);
    if previous == V::U {
        h.table_call(groups, "delete", &[k::TRIGGER])?;
    } else {
        h.table_call(groups, "set", &[k::TRIGGER, previous])?;
    }
    result
}

pub(super) fn snapshot(h: &Heap, object: V) -> R {
    let state = port::create_runtime_target_context_state(h, &[])?;
    let groups = read::groups(h, h.fixed(object, context_slots::RUNTIME_STATE))?;
    let mut cursor = h.local_iter(groups)?;
    while let Some((key, targets)) = h.local_pair(&mut cursor)? {
        set_runtime_target_group(h, state, key, targets)?;
    }
    Ok(state)
}

fn copy_parts(h: &Heap, group: V, source: V) -> Result<(), V> {
    if source.is_nullish() {
        return Ok(());
    }
    let entries = read::main_body_to_part(h, source)?;
    if !entries.is_nullish() {
        h.copy_map_into(group, entries)?;
    }
    Ok(())
}

pub(super) fn resolve_operation_part_transfer_info(h: &Heap, context: V) -> R {
    if context.is_nullish() {
        return Ok(V::U);
    }
    let environment = read::part_transfer_info(h, context)?;
    let event = read::event(h, context)?;
    let payload = if event.is_nullish() {
        V::U
    } else {
        read::payload(h, event)?
    };
    let current = if h.truth(payload) && h.contains(k::PART_TRANSFER_INFO, payload) {
        read::part_transfer_info(h, payload)?
    } else {
        V::U
    };
    if environment == V::U && current == V::U {
        return Ok(V::U);
    }
    let id = read::current_main_body_id(
        h,
        if current.is_nullish() {
            environment
        } else {
            current
        },
    )?;
    let parts = h.collection_new("Map", &[])?;
    // 同一主体的事件部位覆盖环境部位，其余项保留原顺序。
    copy_parts(h, parts, environment)?;
    copy_parts(h, parts, current)?;
    Ok(h.record(layout::PART_INFO, &[id, parts]))
}

pub(super) fn copy_enemy_part_transfer_info(h: &Heap, inherited: V, id: V, part: V) -> R {
    if inherited == V::U && part == V::U {
        return Ok(V::U);
    }
    let parts = h.collection_new("Map", &[])?;
    copy_parts(h, parts, inherited)?;
    if part != V::U {
        h.table_call(parts, "set", &[id, part])?;
    }
    Ok(h.record(layout::PART_INFO, &[id, parts]))
}

fn selected(
    h: &Heap,
    selection: V,
    frame: V,
    present: impl FnMut(V, Option<usize>) -> Result<bool, V>,
) -> R {
    let order = read::order(h, selection)?;
    let switches = read::switches(h, selection)?;
    let markers =
        list(h, switches).map(|item| Ok((h.num(read::frame(h, item)?), read::target_id(h, item)?)));
    Ok(rules::main_target(list(h, order), markers, h.num(frame), present)?.unwrap_or(V::U))
}

pub(super) fn select_main_enemy_target(h: &Heap, selection: V, frame: V, present: V) -> R {
    let test = h.bind_callback(present, V::U);
    let order = read::order(h, selection)?;
    selected(h, selection, frame, |id, index| {
        let result = match index {
            Some(i) => test.invoke(h, &[id, V::num(i as f64), order])?,
            None => test.invoke(h, &[id])?,
        };
        Ok(h.truth(result))
    })
}

pub(super) fn default_enemy_target(h: &Heap, object: V) -> R {
    let selection = h.fixed(object, runtime::ENEMY_TARGETING);
    let frame = read::frame(h, h.fixed(object, runtime::CLOCK))?;
    let id = selected(h, selection, frame, |id, _| {
        runtime::enemy_present(h, object, &[id]).map(|value| h.truth(value))
    })?;
    if id == V::U {
        return Ok(V::U);
    }
    runtime_target_from_entity_id(h, id)
}

pub(super) fn query_enemies_by_tags(h: &Heap, object: V, query: V) -> R {
    let programs = read::enemy_programs(h, h.fixed(object, runtime::OPTIONS))?;
    let mut cursor = h.local_iter(programs)?;
    let mut targets = Vec::new();
    while let Some((id, _)) = h.local_pair(&mut cursor)? {
        let target = runtime_target_from_entity_id(h, id)?;
        let available = if read::scope(h, query)? == k::GLOBAL {
            runtime::query_entity_life_state(h, object, &[target])? == k::ALIVE
        } else {
            h.truth(runtime::can_hit_target(h, object, &[target])?)
        };
        if !available {
            continue;
        }
        let container = runtime::selector_buff_container(h, object, &[target])?;
        if container.is_nullish() {
            continue;
        }
        let matches = call::matches_entity_tags(h, container)?.invoke(
            h,
            container,
            &[read::tags(h, query)?, read::tag_query_type(h, query)?],
        )?;
        if h.truth(matches) {
            targets.push(target);
        }
    }
    if h.truth(read::reverse(h, query)?) {
        targets.reverse();
    }
    Ok(h.array(targets))
}

fn faction(value: V) -> Faction {
    match value {
        k::GOOD => Faction::Good,
        k::BAD => Faction::Bad,
        k::NEUTRAL => Faction::Neutral,
        k::INVALID => Faction::Invalid,
        _ => Faction::Unknown,
    }
}

fn mark_name(mark: Mark) -> V {
    match mark {
        Mark::Any => k::IS_UN_MARKABLE,
        Mark::Ally => k::IS_UN_MARKABLE_ALLY,
        Mark::Anti => k::IS_UN_MARKABLE_ANTI,
    }
}

pub(super) fn is_anti_faction(_h: &Heap, source: V, target: V) -> R {
    Ok(V::bool(rules::hostile(faction(source), faction(target))))
}

pub(super) fn is_faction_target_unmarkable(h: &Heap, source: V, target: V, matches: V) -> R {
    let test = h.bind_callback(matches, V::U);
    rules::unmarkable(faction(source), faction(target), |mark| {
        test.invoke(h, &[mark_name(mark)]).map(|v| h.truth(v))
    })
    .map(V::bool)
}

fn soul(h: &Heap, directory: V, target: V) -> R {
    if read::kind(h, target)? != k::ABILITY_ENTITY {
        return Ok(V::U);
    }
    let instance = h.map_value(
        h.fixed(directory, entities::INSTANCES),
        read::instance_id(h, target)?,
    );
    if instance.is_nullish() {
        return Ok(V::U);
    }
    read::soul(h, read::state(h, instance)?)
}

pub(super) fn main_body(h: &Heap, directory: V, target: V) -> R {
    let soul = soul(h, directory, target)?;
    if soul.is_nullish() {
        return Ok(target);
    }
    let body = read::main_body(h, soul)?;
    Ok(if body.is_nullish() { target } else { body })
}

pub(super) fn channeling_count_target(h: &Heap, directory: V, target: V) -> R {
    let soul = soul(h, directory, target)?;
    if h.truth(soul) && !h.truth(read::can_be_hit_individually(h, soul)?) {
        return read::main_body(h, soul);
    }
    Ok(target)
}

pub(super) fn resolve_part_buff_source(h: &Heap, directory: V, target: V) -> R {
    let soul = soul(h, directory, target)?;
    if !soul.is_nullish() && read::can_be_directly_buffed(h, soul)? == V::F {
        return read::main_body(h, soul);
    }
    Ok(target)
}

pub(super) fn exclusion_target(h: &Heap, directory: V, target: V) -> R {
    let soul = soul(h, directory, target)?;
    if h.truth(soul)
        && !h.truth(read::can_be_directly_buffed(h, soul)?)
        && !h.truth(read::as_individual_in_exclude_target_processor(h, soul)?)
    {
        return read::main_body(h, soul);
    }
    Ok(target)
}

pub(super) fn filter_hit_box_parts(h: &Heap, directory: V, targets: V, input: V, normal: V) -> R {
    let mut result = h.array_values(targets);
    retain_parts(h, directory, &mut result, input, h.truth(normal))?;
    Ok(h.array(result))
}

fn retain_parts(
    h: &Heap,
    directory: V,
    result: &mut Vec<V>,
    input: V,
    normal: bool,
) -> Result<(), V> {
    let mut parts = Vec::new();
    for &member in result.iter() {
        let info = soul(h, directory, member)?;
        if !h.truth(info) || h.truth(read::can_be_hit_individually(h, info)?) {
            continue;
        }
        let angle = read::half_block_angle(h, info)?;
        parts.push(Part {
            part: identity(h, member)?,
            body: identity(h, read::main_body(h, info)?)?,
            blocks: (angle.is_nullish() || h.num(angle) >= 0.0)
                && (!h.truth(read::only_hit_by_normal_attack(h, info)?) || normal),
        });
    }
    if !parts.is_empty() {
        let ids = result
            .iter()
            .map(|&v| identity(h, v))
            .collect::<Result<Vec<_>, _>>()?;
        let preferred = if input == V::U {
            None
        } else {
            Some(identity(h, input)?)
        };
        let removed = rules::blocked_targets(&ids, preferred, &parts);
        let mut i = 0;
        result.retain(|_| {
            let keep = !removed.contains(&ids[i]);
            i += 1;
            keep
        });
    }
    Ok(())
}

fn target_faction(h: &Heap, object: V, directory: V, target: V) -> R {
    match read::kind(h, target)? {
        k::ENEMY => Ok(k::BAD),
        k::OPERATOR => Ok(k::GOOD),
        k::ABILITY_ENTITY => {
            let state = read::runtime_state(h, h.fixed(object, runtime::PROJECTILE_LIFETIMES))?;
            let p = h.map_value(read::instances(h, state)?, read::instance_id(h, target)?);
            if !p.is_nullish() {
                let faction = read::faction(h, p)?;
                if !faction.is_nullish() {
                    return Ok(faction);
                }
            }
            entities::faction(h, directory, &[target])
        }
        _ => Ok(V::U),
    }
}

pub(super) fn query_faction_hit_box(
    h: &Heap,
    object: V,
    owner: V,
    query: V,
    context: V,
    operator: V,
) -> R {
    let directory = h.fixed(object, runtime::ABILITY_ENTITIES);
    let source = target_faction(h, object, directory, owner)?;
    if source == V::U {
        return Err(h.error(&format!(
            "hit-box owner has no declared faction: {}",
            h.string(runtime_target_entity_id(h, owner)?)
        )));
    }
    // 以下三类保持原分组顺序。在调用任何标签、阵营回调前完成候选快照。
    let options = h.fixed(object, runtime::OPTIONS);
    let mut candidates = Vec::new();
    for (id, _) in h.collection_entries(read::enemy_instances(h, options)?) {
        if h.truth(runtime::enemy_present(h, object, &[id])?) {
            candidates.push(runtime_target_from_entity_id(h, id)?);
        }
    }
    for id in list(h, h.fixed(object, runtime::OPERATOR_ORDER)) {
        candidates.push(entity(h, Target::Operator(id)));
    }
    let instances = read::instances(h, h.fixed(directory, entities::RUNTIME_STATE))?;
    let mut cursor = h.local_iter(instances)?;
    while let Some((id, _)) = h.local_pair(&mut cursor)? {
        candidates.push(entity(h, Target::Ability(h.num(id))));
    }

    let mut matches = Vec::new();
    for target in candidates {
        let candidate = target_faction(h, object, directory, target)?;
        if candidate == V::U {
            return Err(h.error("hit-box candidate has no declared faction"));
        }
        let explicit = read::target_factions(h, query)?;
        let allowed = if explicit != V::U {
            list(h, explicit).any(|item| item == candidate)
        } else if read::faction_target(h, query)? == k::ALLY {
            candidate == source
        } else {
            rules::hostile(faction(source), faction(candidate))
        };
        if !allowed {
            continue;
        }
        if h.truth(read::check_alive(h, query)?)
            && runtime::query_entity_life_state(h, object, &[target])? != k::ALIVE
        {
            continue;
        }
        if !h.truth(read::contains_unmarkable(h, query)?) {
            let tags = read::skill_availability_tags(h, options)?;
            if !h.truth(tags) {
                return Err(h.error("hit-box selection requires predefined gameplay tags"));
            }
            let id = runtime_target_entity_id(h, target)?;
            let container =
                read::container(h, runtime::resolve_buff_target_by_id(h, object, &[id])?)?;
            let skip = rules::unmarkable(
                faction(source),
                faction(candidate),
                |mark| -> Result<bool, V> {
                    let rule = call::get_query(h, tags)?.invoke(h, tags, &[mark_name(mark)])?;
                    let result = call::matches_entity_tags(h, container)?.invoke(
                        h,
                        container,
                        &[read::tags(h, rule)?, read::query_type(h, rule)?],
                    )?;
                    Ok(h.truth(result))
                },
            )?;
            if skip {
                continue;
            }
        }
        matches.push(target);
    }

    // 判定部位阻挡依据来源技能，之后才按查询要求替换主体。
    let cast = read::skill_cast_info(h, context)?;
    let skill = if cast.is_nullish() {
        V::U
    } else {
        read::origin_skill_id(h, cast)?
    };
    let mut attack = false;
    if skill != V::U {
        let programs = h.fixed(object, runtime::COMBAT_SKILL_PROGRAMS);
        let mut program = programs::get(h, programs, &[operator, skill])?;
        if program.is_nullish() {
            program = programs::find_by_skill_id(h, programs, &[skill])?;
        }
        attack = !program.is_nullish() && read::native_skill_type(h, program)? == k::ATTACK;
    }
    let inputs = read::action_input_targets(h, context)?;
    let input = if inputs.is_nullish() {
        V::U
    } else {
        h.array_get(inputs, 0)
    };
    retain_parts(h, directory, &mut matches, input, attack)?;
    if h.truth(read::replace_parts_with_main_bodies(h, query)?) {
        for target in &mut matches {
            *target = main_body(h, directory, *target)?;
        }
    }
    Ok(h.array(matches))
}

// 同一输入端口可被多个操作、过滤器或嵌套查询反复使用。这里只取定义字段，
// 不在编译时查找实体，也不提前进入未选中的子查询。
fn selection(h: &Heap, query: V) -> Result<Selection<V>, V> {
    h.action_programs.queries.resolve(query, || {
        use Selection as S;
        let kind = read::kind(h, query)?;
        let targets = || read::targets(h, query);
        let owner = || read::owner(h, query);
        Ok(match kind {
            k::GOD_ENTITY => S::God,
            k::CONTEXT => S::Context(read::key(h, query)?),
            k::INPUT_TARGET => S::Input,
            k::OWNER => S::Owner,
            k::SOURCE => S::Source,
            k::FIXED if read::target(h, query)? != k::ENEMY => S::Caster,
            k::FIXED | k::BATTLE_MAIN_TARGET => S::BattleMain,
            k::TYPHOEA_ARCHERY_SELECTED => S::Archery,
            k::DISTANCE_FILTER => S::Distance {
                targets: targets()?,
                center: read::center(h, query)?,
                threshold: read::threshold(h, query)?,
                operator: read::operator(h, query)?,
            },
            k::TAG_FILTER => S::Tags(targets()?),
            k::BUFF_FILTER => S::Buff {
                targets: targets()?,
                query: read::query(h, query)?,
                required: read::require_buff(h, query)?,
            },
            k::ABILITY_SYSTEM_SOURCE => S::AbilitySource(owner()?),
            k::FACTION_HIT_BOX => S::FactionHitBox(owner()?),
            k::PART_BUFF_SOURCE => S::PartSource(targets()?),
            k::OWNER_SOUL => S::Soul(owner()?),
            k::ABILITY_ENTITY_TARGET => S::EntityTarget(owner()?),
            k::LIMIT => S::Limit {
                targets: targets()?,
                count: read::count(h, query)?,
            },
            k::EXCLUDE => S::Exclude {
                targets: targets()?,
                excluded: read::exclude_targets(h, query)?,
            },
            k::INTERSECTION => S::Intersection {
                targets: targets()?,
                parents: read::parent_targets(h, query)?,
            },
            k::SMART_TARGET_BY_BUFF | k::SMART_TARGET_BY_TAG => S::Smart {
                owner: owner()?,
                by_buff: kind == k::SMART_TARGET_BY_BUFF,
            },
            k::ENEMY_BY_TAGS => S::EnemiesByTags,
            k::UNFINISHED_PROJECTILES => S::Projectiles,
            k::CHARACTER_TEAM | k::MAIN_CHARACTER => {
                let controlled = kind == k::MAIN_CHARACTER;
                let exclude_owner = !controlled && h.truth(read::exclude_owner(h, query)?);
                S::Team {
                    controlled,
                    exclude_owner,
                    owner: if exclude_owner { owner()? } else { V::U },
                }
            }
            k::FIXED_POINT => S::Point {
                owner: owner()?,
                direction: read::direction_target(h, query)?,
                center: read::center(h, query)?,
            },
            k::MAIN_TARGET => S::Main(owner()?),
            k::OWNER_SPAWNED => S::Spawned {
                owner: owner()?,
                same_cast: h.truth(read::same_source_skill_cast(h, query)?),
                entities_only: read::object_type(h, query)? == k::ABILITY_ENTITY,
            },
            _ => S::Unsupported,
        })
    })
}

// 查找来源时常常只需要第一个实体，直接传递引用可避免构造单元素中间组。
enum Direct {
    Single(V),
    Group(V),
}
impl Direct {
    fn group(self, h: &Heap) -> V {
        match self {
            Self::Single(target) => one(h, target),
            Self::Group(group) if group.is_nullish() => empty(h),
            Self::Group(group) => group,
        }
    }
    fn first(self, h: &Heap) -> R {
        match self {
            Self::Single(target) => Ok(target),
            Self::Group(group) if group.is_nullish() => Ok(V::U),
            Self::Group(group) => first_runtime_entity_target(h, group),
        }
    }
}
pub(super) fn resolve_direct_action_targets(h: &Heap, query: V, context: V, caster: V) -> R {
    Ok(direct(h, selection(h, query)?, context, caster)?.map_or(V::U, |v| v.group(h)))
}
fn direct(h: &Heap, selection: Selection<V>, context: V, caster: V) -> Result<Option<Direct>, V> {
    use Selection as S;
    let entity_id = |id| {
        if id == V::U {
            Ok(V::U)
        } else {
            runtime_target_from_entity_id(h, id)
        }
    };
    Ok(Some(match selection {
        S::God => Direct::Single(entity(h, Target::God)),
        S::Context(key) => {
            let groups = read::target_context(h, context)?;
            Direct::Group(if groups.is_nullish() {
                V::U
            } else {
                lookup_group(h, groups, key)?
            })
        }
        S::Input => Direct::Group(read::action_input_targets(h, context)?),
        S::Owner => Direct::Single(entity_id(read::action_owner_id(h, context)?)?),
        S::Source => Direct::Single(entity_id(read::action_source_id(h, context)?)?),
        S::Caster => {
            if caster == V::U {
                return Err(h.error("caster target requires an operator"));
            }
            Direct::Single(runtime_target_from_entity_id(h, caster)?)
        }
        _ => return Ok(None),
    }))
}

fn normalize_filter(h: &Heap, targets: V, others: V, normalize: V, intersection: bool) -> R {
    let resolve = h.bind_callback(normalize, V::U);
    let mut ids = Vec::with_capacity(h.collection_len(others));
    for (index, item) in list(h, others).enumerate() {
        let normalized = resolve.invoke(h, &[item, V::num(index as f64), others])?;
        ids.push(identity(h, normalized)?);
    }
    filter(h, targets, |target| {
        for &other in &ids {
            if identity(h, resolve.invoke(h, &[target])?)? == other {
                return Ok(intersection);
            }
        }
        Ok(!intersection)
    })
}

pub(super) fn exclude_targets(h: &Heap, object: V, targets: V, excluded: V) -> R {
    let queries = h.fixed(object, executor::QUERIES);
    let normalize = read::exclusion_target(h, queries)?;
    if !h.truth(normalize) {
        return Err(h.error("target exclusion requires the ability entity directory"));
    }
    normalize_filter(h, targets, excluded, normalize, false)
}

#[derive(Clone, Copy)]
enum TagFilters {
    One(V),
    Many(V),
}

fn tag_filter(h: &Heap, queries: V, targets: V, filters: TagFilters) -> R {
    let test = callback(
        h,
        queries,
        read::matches_tags(h, queries)?,
        "TagValidator requires entity tags",
    )?;
    filter(h, targets, |target| {
        if read::kind(h, target)? == k::SPATIAL_POINT {
            return Ok(true);
        }
        let matches = |filter: V, query: bool| -> Result<bool, V> {
            let tags = read::tags(h, filter)?;
            let mode = if query {
                read::tag_query_type(h, filter)?
            } else {
                read::query_type(h, filter)?
            };
            let input = h.record(layout::TAGS, &[tags, mode]);
            Ok(test.invoke(h, &[target, input])? != V::F)
        };
        match filters {
            TagFilters::One(query) => matches(query, true),
            TagFilters::Many(items) => {
                for item in list(h, items) {
                    if !matches(item, false)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
        }
    })
}

pub(super) fn filter_targets_by_tags(h: &Heap, object: V, targets: V, filters: V) -> R {
    tag_filter(
        h,
        h.fixed(object, executor::QUERIES),
        targets,
        TagFilters::Many(filters),
    )
}

struct Query<'a> {
    h: &'a Heap,
    object: V,
    context: V,
    directory: V,
    caster: V,
}

impl<'a> Query<'a> {
    fn new(h: &'a Heap, object: V, context: V) -> Self {
        Self {
            h,
            object,
            context,
            directory: h.fixed(object, executor::QUERIES),
            caster: h.fixed(object, executor::OPERATOR_ID),
        }
    }

    fn main_target(&self) -> R {
        let h = self.h;
        let read = callback(
            h,
            self.directory,
            read::main_target(h, self.directory)?,
            "main target requires an entity directory",
        )?;
        Ok(one(h, read.invoke(h, &[])?))
    }

    fn first(&self, query: V) -> R {
        let input = selection(self.h, query)?;
        if let Some(direct) = direct(self.h, input, self.context, self.caster)? {
            return direct.first(self.h);
        }
        first_runtime_entity_target(self.h, self.complex(query, input)?)
    }
    fn resolve(&self, query: V) -> R {
        let input = selection(self.h, query)?;
        if let Some(direct) = direct(self.h, input, self.context, self.caster)? {
            return Ok(direct.group(self.h));
        }
        self.complex(query, input)
    }
    fn complex(&self, query: V, input: Selection<V>) -> R {
        use Selection as S;
        let h = self.h;
        let dir = self.directory;
        match input {
            S::Archery => {
                let selected = callback(
                    h,
                    dir,
                    read::typhoea_archery_selected(h, dir)?,
                    "archery selected target directory is unavailable",
                )?;
                Ok(h.array(h.items(selected.invoke(h, &[])?)?))
            }
            S::BattleMain => self.main_target(),
            S::Distance {
                targets,
                center,
                threshold,
                operator,
            } => {
                let targets = self.resolve(targets)?;
                let center = self.resolve(center)?;
                if !h.truth(h.array_get(center, 0)) {
                    return Ok(empty(h));
                }
                let threshold = port::resolve_action_value_operand(
                    h,
                    &[threshold, read::blackboard(h, self.context)?],
                )?;
                let matches = rule_bridge::compare(
                    h,
                    V::num(0.0),
                    V::num(h.num(threshold) as f32 as f64),
                    operator,
                    V::U,
                )?;
                if h.truth(matches) {
                    return Ok(targets);
                }
                filter(h, targets, |target| {
                    Ok(read::kind(h, target)? == k::SPATIAL_POINT)
                })
            }
            S::Tags(targets) => tag_filter(h, dir, self.resolve(targets)?, TagFilters::One(query)),
            S::Buff {
                targets,
                query,
                required,
            } => {
                let matches = callback(
                    h,
                    dir,
                    read::has_matching_buff(h, dir)?,
                    "BuffValidator requires a target Buff query",
                )?;
                filter(h, self.resolve(targets)?, |target| {
                    if read::kind(h, target)? == k::SPATIAL_POINT {
                        return Ok(true);
                    }
                    let result = matches.invoke(h, &[target, query])?;
                    Ok(result == V::U || result == required)
                })
            }
            S::AbilitySource(owner) => {
                let owner = self.first(owner)?;
                if owner == V::U {
                    return Ok(empty(h));
                }
                let id = runtime_target_entity_id(h, owner)?;
                if id == V::U {
                    return Ok(empty(h));
                }
                let find = callback(
                    h,
                    dir,
                    read::find_ability_system_source(h, dir)?,
                    "SourceFinder requires a single-level AbilitySystem source query",
                )?;
                Ok(h.array(vec![find.invoke(h, &[id])?]))
            }
            S::FactionHitBox(owner) => {
                let owner = self.first(owner)?;
                if !h.truth(owner) {
                    return Ok(empty(h));
                }
                let hit_box = callback(
                    h,
                    dir,
                    read::faction_hit_box(h, dir)?,
                    "ally hit-box query requires scene targets",
                )?;
                hit_box.invoke(h, &[owner, query, self.context])
            }
            S::PartSource(targets) => {
                let resolve = callback(
                    h,
                    V::U,
                    read::part_buff_source(h, dir)?,
                    "part Buff source query requires an entity directory",
                )?;
                let targets = self.resolve(targets)?;
                let mapped = list(h, targets)
                    .enumerate()
                    .map(|(i, t)| resolve.invoke(h, &[t, V::num(i as f64), targets]))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(h.array(mapped))
            }
            S::Soul(owner) => {
                let owner = self.first(owner)?;
                if !h.truth(owner) {
                    return Ok(empty(h));
                }
                let soul = callback(
                    h,
                    dir,
                    read::owner_soul(h, dir)?,
                    "owner soul query requires an entity directory",
                )?;
                Ok(one(h, soul.invoke(h, &[owner])?))
            }
            S::EntityTarget(owner) => {
                let targets = callback(
                    h,
                    dir,
                    read::ability_entity_target(h, dir)?,
                    "ability entity target query requires an entity directory",
                )?;
                let owner = self.first(owner)?;
                if owner.is_nullish() || read::kind(h, owner)? != k::ABILITY_ENTITY {
                    return Ok(empty(h));
                }
                clone_group(h, targets.invoke(h, &[owner])?, false)
            }
            S::Limit { targets, count } => {
                if !count.is_num() || !rules::valid_count(count.number()) {
                    return Err(h.error("target limit must be a non-negative safe integer"));
                }
                h.array_call(self.resolve(targets)?, "slice", &[V::num(0.0), count])
            }
            S::Exclude { targets, excluded } => exclude_targets(
                h,
                self.object,
                self.resolve(targets)?,
                self.resolve(excluded)?,
            ),
            S::Intersection { targets, parents } => {
                let targets = self.resolve(targets)?;
                let parents = self.resolve(parents)?;
                let normalize = read::part_buff_source(h, dir)?;
                if !h.truth(normalize) {
                    return Err(h.error("target containment requires the ability entity directory"));
                }
                normalize_filter(h, targets, parents, normalize, true)
            }
            S::Smart { owner, by_buff } => self.smart(query, owner, by_buff),
            S::EnemiesByTags => callback(
                h,
                dir,
                read::enemies_by_tags(h, dir)?,
                "enemy tag query requires a target tag reader",
            )?
            .invoke(h, &[query]),
            S::Projectiles => callback(
                h,
                dir,
                read::list_unfinished_projectiles(h, dir)?,
                "projectile query requires a directory",
            )?
            .invoke(h, &[]),
            S::Team {
                controlled,
                exclude_owner,
                owner,
            } => self.team(controlled, exclude_owner, owner),
            S::Point {
                owner,
                direction,
                center,
            } => {
                if !h.truth(self.first(owner)?) {
                    return Ok(empty(h));
                }
                self.resolve(direction)?;
                self.resolve(center)?;
                Ok(one(h, self.point()?))
            }
            S::Main(owner) => {
                if h.truth(self.first(owner)?) {
                    self.main_target()
                } else {
                    Ok(empty(h))
                }
            }
            S::Spawned {
                owner,
                same_cast,
                entities_only,
            } => {
                let owner = self.first(owner)?;
                if !h.truth(owner) {
                    return Ok(empty(h));
                }
                self.spawned(owner, same_cast, entities_only)
            }
            _ => Err(h.error("unsupported action target query")),
        }
    }

    fn smart(&self, query: V, owner: V, by_buff: bool) -> R {
        let h = self.h;
        let dir = self.directory;
        let enemies = read::enemies_by_tags(h, dir)?;
        if by_buff && (!h.truth(enemies) || !h.truth(read::has_matching_buff(h, dir)?)) {
            return Err(h.error("smart Buff query requires enemy and Buff readers"));
        }
        let find = callback(h, dir, enemies, "smart target query requires enemy tags")?;
        if self.first(owner)? == V::U {
            return Ok(empty(h));
        }
        let found = if by_buff {
            let selection = h.record(layout::BY_BUFF, &[k::ENEMY_BY_TAGS, empty(h), k::HAS_ALL]);
            let candidates = find.invoke(h, &[selection])?;
            let test = h.bind_callback(read::has_matching_buff(h, dir)?, dir);
            let mut chosen = V::U;
            for candidate in list(h, candidates) {
                let matcher = h.record(layout::MATCHER, &[k::ID, read::buff_ids(h, query)?]);
                if h.truth(test.invoke(h, &[candidate, matcher])?) {
                    chosen = candidate;
                    break;
                }
            }
            chosen
        } else {
            let selection = h.record(
                layout::BY_TAGS,
                &[
                    k::ENEMY_BY_TAGS,
                    read::tag_query_type(h, query)?,
                    read::tags(h, query)?,
                ],
            );
            h.array_get(find.invoke(h, &[selection])?, 0)
        };
        if found.is_nullish() {
            self.main_target()
        } else {
            Ok(one(h, found))
        }
    }

    fn team(&self, controlled: bool, exclude_owner: bool, requested: V) -> R {
        let h = self.h;
        let team = read::character_team(h, self.directory)?;
        if !h.truth(team) {
            return Err(h.error(if controlled {
                "main-character query requires a character team"
            } else {
                "team query requires a character team"
            }));
        }
        let mut owner_id = V::U;
        if exclude_owner {
            if requested.is_nullish() {
                let id = read::action_owner_id(h, self.context)?;
                if id != V::U {
                    owner_id = runtime_target_entity_id(h, runtime_target_from_entity_id(h, id)?)?;
                }
            } else {
                let owner = self.first(requested)?;
                if owner != V::U {
                    owner_id = runtime_target_entity_id(h, owner)?;
                }
            }
        }
        let ids = h
            .bind_callback(read::list_operator_ids(h, team)?, team)
            .invoke(h, &[])?;
        if controlled {
            let test = h.bind_callback(read::is_operator_controlled(h, team)?, V::U);
            for (index, id) in list(h, ids).enumerate() {
                if h.truth(test.invoke(h, &[id, V::num(index as f64), ids])?) {
                    return Ok(one(h, entity(h, Target::Operator(id))));
                }
            }
            return Ok(empty(h));
        }
        // 角色队伍查询倒序；findCharacterTeamTargets 按编队顺序。
        let mut targets = Vec::new();
        for index in (0..h.collection_len(ids)).rev() {
            let id = h.array_get(ids, index);
            if id != owner_id {
                targets.push(entity(h, Target::Operator(id)));
            }
        }
        Ok(h.array(targets))
    }

    fn spawned(&self, owner: V, same_cast: bool, entities_only: bool) -> R {
        let h = self.h;
        let dir = self.directory;
        let owner_id = runtime_target_entity_id(h, owner)?;
        let request = h.object(&[(k::OWNER_ID, owner_id)]);
        if same_cast {
            let cast = read::skill_cast_info(h, self.context)?;
            let cast_id = if cast.is_nullish() {
                V::U
            } else {
                read::skill_cast_id(h, cast)?
            };
            if cast_id == V::U {
                return Err(h.error("same-cast target query requires SkillCastInfo"));
            }
            h.define(request, k::SOURCE_SKILL_CAST_ID, cast_id);
        }
        let find = callback(
            h,
            dir,
            read::owner_spawned(h, dir)?,
            "target query requires an entity directory",
        )?;
        let entities = find.invoke(h, &[request])?;
        if entities_only {
            return Ok(entities);
        }
        let projectiles = callback(
            h,
            dir,
            read::owner_spawned_projectiles(h, dir)?,
            "all owner-spawned targets require a projectile directory",
        )?;
        let mut items = h.items(entities)?;
        items.extend(h.items(projectiles.invoke(h, &[owner_id])?)?);
        let mut ordered = Vec::with_capacity(items.len());
        for target in items {
            let id = if read::kind(h, target)? == k::ABILITY_ENTITY {
                Some(h.num(read::instance_id(h, target)?))
            } else {
                None
            };
            ordered.push((target, id));
        }
        ordered.sort_by(|(_, left), (_, right)| match (left, right) {
            (Some(a), Some(b)) => a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal),
            _ => std::cmp::Ordering::Equal,
        });
        Ok(h.array(ordered.into_iter().map(|(target, _)| target).collect()))
    }
}

pub(super) fn query_targets(h: &Heap, object: V, query: V, context: V) -> R {
    Query::new(h, object, context).resolve(query)
}

/// 只有 Buff 来源查询允许省略输入，省略时使用 source 端口。
pub(super) fn buff_source(h: &Heap, object: V, query: V, context: V) -> R {
    let reader = Query::new(h, object, context);
    if query.is_nullish() {
        let source = read::action_source_id(h, context)?;
        if source == V::U {
            return Ok(V::U);
        }
        return runtime_target_from_entity_id(h, source);
    }
    reader.first(query)
}

fn lowest_health(h: &Heap, ids: impl Iterator<Item = V>, query: V) -> R {
    let mut ids = ids.peekable();
    if ids.peek().is_none() {
        return Ok(V::U);
    }
    let resolve = h.bind_callback(read::resolve_vitals(h, query)?, query);
    let mut candidates = Vec::with_capacity(ids.size_hint().1.unwrap_or_default());
    for id in ids {
        let vitals = resolve.invoke(h, &[id])?;
        let ratio = h.num(read::health(h, vitals)?) / h.num(read::max_health(h, vitals)?);
        candidates.push((id, ratio));
    }
    rules::lowest_ratio(&candidates, |a, b| {
        h.text(a)
            .encode_utf16()
            .cmp(h.text(b).encode_utf16())
            .is_lt()
    })
    .ok_or_else(|| h.error("Cannot read 'operatorId' of undefined"))
}

pub(super) fn select_lowest_health_ratio(h: &Heap, _object: V, ids: V, query: V) -> R {
    Ok(one(h, lowest_health(h, list(h, ids), query)?))
}

pub(super) fn find_character_team_targets(h: &Heap, object: V, step: V, context: V) -> R {
    let groups = if context.is_nullish() {
        V::U
    } else {
        read::target_context(h, context)?
    };
    if groups == V::U {
        return Err(h.error("findCharacterTeamTargets requires a combat target context"));
    }
    let team = read::character_team(h, h.fixed(object, executor::QUERIES))?;
    if team == V::U {
        return Err(h.error("findCharacterTeamTargets requires a character-team query runtime"));
    }
    let p = read::parameters(h, step)?;
    let selection = read::selection(h, p)?;
    let all = h
        .bind_callback(read::list_operator_ids(h, team)?, team)
        .invoke(h, &[])?;
    let mut ids = Vec::new();
    for id in list(h, all) {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    match read::kind(h, selection)? {
        k::ALL_OPERATORS => (),
        k::CONTROLLED_OPERATOR => {
            let controlled = h.bind_callback(read::is_operator_controlled(h, team)?, V::U);
            let source = h.array(ids);
            ids = Vec::new();
            for (i, id) in list(h, source).enumerate() {
                if h.truth(controlled.invoke(h, &[id, V::num(i as f64), source])?) {
                    ids.push(id);
                }
            }
        }
        _ => {
            if read::exclude_caster(h, selection)? == V::T {
                let caster = h.fixed(object, executor::OPERATOR_ID);
                ids.retain(|&id| id != caster);
            }
            if read::exclude_current_target(h, selection)? == V::T {
                let target = read::current_target(h, context)?;
                if target.is_nullish() || read::kind(h, target)? != k::OPERATOR {
                    return Err(h.error("excludeCurrentTarget requires a current operator target"));
                }
                let current = read::operator_id(h, target)?;
                ids.retain(|&id| id != current);
            }
            let key = read::excluded_context_key(h, selection)?;
            if key != V::U {
                let excluded = call::get(h, groups)?.invoke(h, groups, &[key])?;
                for item in list(h, excluded) {
                    if read::kind(h, item)? == k::OPERATOR {
                        let excluded_id = read::operator_id(h, item)?;
                        ids.retain(|&id| id != excluded_id);
                    }
                }
            }
            let selected = lowest_health(h, ids.iter().copied(), team)?;
            ids.clear();
            if selected != V::U {
                ids.push(selected);
            }
        }
    }
    let targets = ids
        .into_iter()
        .map(|id| entity(h, Target::Operator(id)))
        .collect();
    save(h, groups, p, h.array(targets))?;
    Ok(V::U)
}

fn contains_all(h: &Heap, parents: V, children: V) -> Result<bool, V> {
    for child in list(h, children) {
        if includes_runtime_target(h, parents, child)? != V::T {
            return Ok(false);
        }
    }
    Ok(true)
}

impl Query<'_> {
    fn number(&self, operand: V) -> Result<f64, V> {
        let h = self.h;
        let board = read::blackboard(h, self.context)?;
        Ok(h.num(port::resolve_action_value_operand(h, &[operand, board])?))
    }

    fn point(&self) -> R {
        let h = self.h;
        let state = h.fixed(self.object, executor::RUNTIME_STATE);
        let id = h.num(read::next_spatial_point_id(h, state)?);
        write::next_spatial_point_id(h, state, V::num(id + 1.0))?;
        Ok(entity(h, Target::Point(id)))
    }

    fn groups(&self) -> R {
        if self.context.is_nullish() {
            Ok(V::U)
        } else {
            read::target_context(self.h, self.context)
        }
    }

    fn transfer(&self, p: V) -> R {
        let h = self.h;
        let source = first_runtime_entity_target(h, self.resolve(read::source(h, p)?)?)?;
        if source == V::U {
            return Ok(empty(h));
        }
        let id = runtime_target_entity_id(h, source)?;
        if id == V::U {
            return Ok(one(h, source));
        }
        let info = port::resolve_operation_part_transfer_info(h, &[self.context])?;
        let part = if info.is_nullish() {
            V::U
        } else {
            h.map_value(read::main_body_to_part(h, info)?, id)
        };
        let target = if part == V::U {
            source
        } else {
            runtime_target_from_entity_id(h, part)?
        };
        Ok(one(h, target))
    }

    fn push(&self, p: V, push_back: bool) -> R {
        let h = self.h;
        let life = read::entity_life_state(h, self.directory)?;
        if !h.truth(self.context) || !h.truth(life) {
            return Err(h.error(if push_back {
                "pushBack requires action context and entity life-state queries"
            } else {
                "blowOffEnemy requires action context and entity life-state queries"
            }));
        }
        let source = first_runtime_entity_target(h, self.resolve(read::source(h, p)?)?)?;
        if !h.truth(source)
            || h.bind_callback(life, self.directory).invoke(h, &[source])? != k::ALIVE
        {
            return Ok(V::F);
        }
        if h.collection_len(self.resolve(read::targets(h, p)?)?) == 0 {
            return Ok(V::F);
        }
        if push_back {
            self.resolve(read::source_point(h, p)?)?;
        }
        Ok(V::T)
    }

    fn pull(&self, p: V) -> R {
        let h = self.h;
        let position = read::has_position(h, self.directory)?;
        let process = read::process_pull_target(h, self.directory)?;
        if !h.truth(self.context) || !h.truth(position) || !h.truth(process) {
            return Err(h.error("pull requires action context, position and component queries"));
        }
        let position = h.bind_callback(position, V::U);
        let process = h.bind_callback(process, V::U);
        // 查询目的地可能改变待选组，先取原候选快照。
        let targets = h.array_values(self.resolve(read::targets(h, p)?)?);
        let destination = self.resolve(read::destination(h, p)?)?;
        let mut found = false;
        for (index, item) in list(h, destination).enumerate() {
            if h.truth(position.invoke(h, &[item, V::num(index as f64), destination])?) {
                found = true;
                break;
            }
        }
        let mut result = read::always_next(h, p)?;
        if !found {
            return Ok(result);
        }
        for target in targets {
            if !h.truth(position.invoke(h, &[target])?) {
                continue;
            }
            let ty = port::resolve_combat_object_type(
                h,
                &[
                    target,
                    read::resolve_ability_entity_object_type(h, self.directory)?,
                ],
            )?;
            let selected = if read::target_type(h, p)? == h.str("Enemy") {
                matches!(ty, k::ENEMY | k::ENEMY_PART)
            } else {
                ty == k::CHARACTER
            };
            // 处理成功的候选不会阻止后续目标触发自身回调。
            if selected && h.truth(process.invoke(h, &[target])?) {
                result = V::T;
            }
        }
        Ok(result)
    }

    fn slot_target(&self, p: V, next_alive: bool) -> R {
        let h = self.h;
        let groups = self.groups()?;
        if !h.truth(groups) || !h.truth(read::save_to_context_key(h, p)?) {
            return Ok(V::F);
        }
        let chosen = if next_alive {
            let team = read::character_team(h, self.directory)?;
            let (count, slot) = if team.is_nullish() {
                (V::U, V::U)
            } else {
                (
                    read::squad_slot_count(h, team)?,
                    read::read_squad_slot(h, team)?,
                )
            };
            let life = read::entity_life_state(h, self.directory)?;
            if !count.is_num()
                || !count.number().is_finite()
                || count.number().fract() != 0.0
                || count.number() < 0.0
                || !h.truth(slot)
                || !h.truth(life)
            {
                return Err(h.error(
                    "next alive squad member requires complete squad slots and entity life states",
                ));
            }
            let start = self.number(read::slot_index(h, p)?)?.trunc();
            let slot = h.bind_callback(slot, V::U);
            let life = h.bind_callback(life, V::U);
            let mut selected = V::U;
            for offset in 1..=count.number() as usize {
                let index = h.int(V::num(start + offset as f64)) as f64 % count.number();
                let id = slot.invoke(h, &[V::num(index)])?;
                if id == V::U {
                    continue;
                }
                let target = entity(h, Target::Operator(id));
                match life.invoke(h, &[target])? {
                    V::U | k::UNKNOWN => {
                        return Err(h.error(&format!(
                            "squad member '{}' has no known life state",
                            h.string(id)
                        )))
                    }
                    k::ALIVE => {
                        selected = target;
                        break;
                    }
                    _ => (),
                }
            }
            selected
        } else {
            let index = self.number(read::slot_index(h, p)?)?.trunc();
            let team = read::character_team(h, self.directory)?;
            if team.is_nullish() {
                return Ok(V::F);
            }
            let slot = read::read_squad_slot(h, team)?;
            if slot.is_nullish() {
                return Ok(V::F);
            }
            let id = h.bind_callback(slot, team).invoke(h, &[V::num(index)])?;
            if id == V::U {
                return Ok(V::F);
            }
            entity(h, Target::Operator(id))
        };
        // 没有下一位存活干员时保留此前的命名组。
        if chosen == V::U {
            return Ok(V::F);
        }
        save(h, groups, p, one(h, chosen))?;
        Ok(V::T)
    }

    fn copy(&self, p: V) -> R {
        let h = self.h;
        let mut targets = self.resolve(read::source(h, p)?)?;
        let exclude = read::exclude_targets(h, p)?;
        if exclude != V::U {
            targets = exclude_targets(h, self.object, targets, self.resolve(exclude)?)?;
        }
        let replace = h.truth(read::replace_parts_with_main_bodies(h, p)?);
        if replace {
            let main = read::main_body(h, self.directory)?;
            if main == V::U {
                return Err(h.error("part replacement requires the ability entity directory"));
            }
            let resolve = h.bind_callback(main, self.directory);
            let items = list(h, targets)
                .map(|target| resolve.invoke(h, &[target]))
                .collect::<Result<Vec<_>, _>>()?;
            targets = h.array(items);
        }
        if h.truth(read::convert_entities_to_positions(h, p)?) {
            let mut points = Vec::with_capacity(h.collection_len(targets));
            for target in list(h, targets) {
                points.push(if read::kind(h, target)? == k::SPATIAL_POINT {
                    target
                } else {
                    self.point()?
                });
            }
            return Ok(h.array(points));
        }
        Ok(targets)
    }

    fn create_points(&self, p: V) -> R {
        let h = self.h;
        let count = self.number(read::count(h, p)?)?.ceil();
        if !rules::valid_count(count.abs()) {
            return Err(range_error(
                h,
                "spatial point count must be finite and safely representable",
            ));
        }
        let origin = read::origin(h, p)?;
        if origin != V::U {
            let origins = self.resolve(origin)?;
            if h.collection_len(origins) > 1 {
                return Err(h.error("spatial point origin must resolve to at most one target"));
            }
            if h.array_get(origins, 0) == V::U {
                return Ok(empty(h));
            }
        }
        let count = count.max(0.0) as usize;
        let mut points = Vec::new();
        points
            .try_reserve_exact(count)
            .map_err(|_| range_error(h, "Invalid array length"))?;
        for _ in 0..count {
            points.push(self.point()?);
        }
        Ok(h.array(points))
    }

    fn merge(&self, p: V) -> R {
        let h = self.h;
        let mut targets = Vec::new();
        let mut ids = Vec::new();
        for source in list(h, read::sources(h, p)?) {
            for target in list(h, self.resolve(source)?) {
                let id = identity(h, target)?;
                if !ids.contains(&id) {
                    ids.push(id);
                    targets.push(target);
                }
            }
        }
        Ok(h.array(targets))
    }
}

fn save(h: &Heap, groups: V, p: V, targets: V) -> Result<(), V> {
    let key = read::save_to_context_key(h, p)?;
    if h.known_instance(groups, context_slots::LAYOUT) {
        set(h, groups, key, targets).map(drop)
    } else {
        call::set(h, groups)?
            .invoke(h, groups, &[key, targets])
            .map(drop)
    }
}

pub(super) fn execute(h: &Heap, object: V, step: V, context: V) -> R {
    let query = Query::new(h, object, context);
    let kind = read::kind(h, step)?;
    let p = read::parameters(h, step)?;
    match kind {
        k::BLOW_OFF_ENEMY | k::PUSH_BACK => return query.push(p, kind == k::PUSH_BACK),
        k::PULL => return query.pull(p),
        k::SAVE_TARGET_DISTANCE => {
            if context == V::U {
                return Err(h.error("saveTargetDistance requires an action context"));
            }
            let source = first_runtime_entity_target(h, query.resolve(read::source(h, p)?)?)?;
            let target = first_runtime_entity_target(h, query.resolve(read::target(h, p)?)?)?;
            if source != V::U && target != V::U {
                let blackboard = read::blackboard(h, context)?;
                call::assign_dynamic_unconditionally(h, blackboard)?.invoke(
                    h,
                    blackboard,
                    &[read::output_key(h, p)?, V::num(0.0)],
                )?;
            }
            return Ok(V::T);
        }
        k::FIND_CHARACTER_BY_SQUAD_SLOT | k::FIND_NEXT_ALIVE_CHARACTER_BY_SQUAD_SLOT => {
            return query.slot_target(p, kind == k::FIND_NEXT_ALIVE_CHARACTER_BY_SQUAD_SLOT);
        }
        k::FIND_CHARACTER_TEAM_TARGETS => {
            find_character_team_targets(h, object, step, context)?;
            return Ok(V::T);
        }
        k::SAVE_TRANSFERRED_SOURCE if read::save_to_context_key(h, p)? == h.str("") => {
            return Ok(V::T)
        }
        _ => (),
    }
    let groups = query.groups()?;
    let result = match kind {
        k::PICK_CONTEXT_TARGET => {
            if groups == V::U {
                return Err(h.error("Context target selection requires a combat target context"));
            }
            let index = query.number(read::index(h, p)?)?;
            if !index.is_finite() || index.fract() != 0.0 || index < 0.0 {
                return Err(range_error(
                    h,
                    "Context target index must be a non-negative integer",
                ));
            }
            let targets = lookup_group(h, groups, read::source_context_key(h, p)?)?;
            if targets.is_nullish() {
                return Ok(V::F);
            }
            let target = h.array_get(targets, index as usize);
            if target == V::U {
                return Ok(V::F);
            }
            let key = read::save_to_context_key(h, p)?;
            if h.known_instance(groups, context_slots::LAYOUT) {
                set_single(h, groups, key, target)?;
            } else {
                call::set_single(h, groups)?.invoke(h, groups, &[key, target])?;
            }
            return Ok(V::T);
        }
        k::PHYSICS_CAST => {
            if !h.truth(groups) || !h.truth(read::height(h, query.directory)?) {
                return Err(h.error("physicsCast requires target context and ground height query"));
            }
            let source = first_runtime_entity_target(h, query.resolve(read::source(h, p)?)?)?;
            let height = if h.truth(source) {
                h.bind_callback(read::height(h, query.directory)?, query.directory)
                    .invoke(h, &[source])?
            } else {
                V::U
            };
            let hit = if height == V::U {
                false
            } else {
                let distance = h.num(height) + h.num(read::start_height_offset(h, p)?);
                distance >= 0.0 && distance <= h.num(read::max_distance(h, p)?)
            };
            save(
                h,
                groups,
                p,
                if hit {
                    one(h, query.point()?)
                } else {
                    empty(h)
                },
            )?;
            return Ok(V::bool(hit));
        }
        k::SAVE_TRANSFERRED_SOURCE => {
            if !h.truth(groups) {
                return Err(h.error("saveTransferredSource requires a target context"));
            }
            query.transfer(p)?
        }
        k::FIND_TARGETS => {
            if !h.truth(groups) {
                return Err(h.error("findTargets requires a target context"));
            }
            if !h.truth(query.first(read::owner(h, p)?)?) {
                return Ok(V::F);
            }
            let center = read::center(h, p)?;
            if center != V::U && h.collection_len(query.resolve(center)?) == 0 {
                return Ok(V::F);
            }
            query.resolve(read::query(h, p)?)?
        }
        k::COPY_CONTEXT_TARGETS => {
            if !h.truth(groups) {
                return Err(h.error("copyContextTargets requires a target context"));
            }
            query.copy(p)?
        }
        k::CREATE_SPATIAL_POINT_TARGETS => {
            if groups == V::U {
                return Err(h.error("createSpatialPointTargets requires a combat target context"));
            }
            query.create_points(p)?
        }
        _ => {
            if groups == V::U {
                return Err(h.error("mergeContextTargets requires a combat target context"));
            }
            query.merge(p)?
        }
    };
    save(h, groups, p, result)?;
    Ok(V::T)
}

pub(super) fn evaluate(h: &Heap, object: V, condition: V, context: V) -> R {
    let kind = read::kind(h, condition)?;
    if !h.truth(context) {
        return Err(h.error(match kind {
            k::ENTITY_COUNT_COMPARE => "entity count requires an action context",
            k::TARGET_DISTANCE => "targetDistance requires an action context",
            k::TARGET_OBJECT_TYPE_MATCH => "object type check requires an action context",
            k::TARGETS_EQUAL => "targetsEqual requires an action context",
            _ => "targetContains requires an action context",
        }));
    }
    let query = Query::new(h, object, context);
    match kind {
        k::ENTITY_COUNT_COMPARE => {
            let check = callback(
                h,
                V::U,
                read::entity_life_state(h, query.directory)?,
                "entity count requires an entity directory",
            )?;
            let mut count = 0.0;
            for target in list(h, query.resolve(read::target(h, condition)?)?) {
                if read::kind(h, target)? == k::SPATIAL_POINT {
                    continue;
                }
                let state = check.invoke(h, &[target])?;
                if state == V::U {
                    continue;
                }
                if h.truth(read::exclude_dead_entity(h, condition)?) {
                    if state == k::UNKNOWN {
                        return Err(h.error("entity count cannot resolve target life state"));
                    }
                    if state == k::DEAD {
                        continue;
                    }
                }
                count += 1.0;
            }
            let passed = rule_bridge::compare(
                h,
                V::num(count),
                read::value(h, condition)?,
                read::operator(h, condition)?,
                V::U,
            )?;
            if !h.truth(passed) {
                return Ok(V::F);
            }
            let key = read::output_key(h, condition)?;
            if key != V::U {
                let board = read::blackboard(h, context)?;
                let old = call::get_number(h, board)?.invoke(h, board, &[key])?;
                if old == V::U {
                    return Err(h.error(&format!(
                        "action blackboard value '{}' is missing",
                        h.string(key)
                    )));
                }
                if rules::count_changed(h.num(old), count) {
                    call::assign_dynamic_unconditionally(h, board)?.invoke(
                        h,
                        board,
                        &[key, V::num(count)],
                    )?;
                }
            }
            Ok(V::T)
        }
        k::TARGET_DISTANCE => {
            let source = h.array_get(query.resolve(read::source(h, condition)?)?, 0);
            let target = h.array_get(query.resolve(read::target(h, condition)?)?, 0);
            if !h.truth(source) || !h.truth(target) {
                return Ok(V::F);
            }
            let threshold = h.num(read::distance(h, condition)?) as f32;
            Ok(V::bool(if h.truth(read::less_than(h, condition)?) {
                0.0 <= threshold
            } else {
                0.0 > threshold
            }))
        }
        k::TARGET_OBJECT_TYPE_MATCH => {
            let targets = query.resolve(read::target(h, condition)?)?;
            for target in list(h, targets) {
                let selection = read::object_types(h, condition)?;
                let resolver = read::resolve_ability_entity_object_type(h, query.directory)?;
                let ty = port::resolve_combat_object_type(h, &[target, resolver])?;
                if h.truth(port::matches_combat_object_type(h, &[selection, ty])?) {
                    return Ok(V::T);
                }
            }
            Ok(V::F)
        }
        k::TARGETS_EQUAL => {
            let a = query.resolve(read::first(h, condition)?)?;
            let b = query.resolve(read::second(h, condition)?)?;
            Ok(V::bool(contains_all(h, b, a)? && contains_all(h, a, b)?))
        }
        _ => {
            let parents = query.resolve(read::parent(h, condition)?)?;
            let children = query.resolve(read::child(h, condition)?)?;
            contains_all(h, parents, children).map(V::bool)
        }
    }
}
