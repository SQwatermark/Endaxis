//! 对应 EventContextConditionExecutor。事件类型集合在翻译时从 combatAbilityEvent.ts 取得，
//! 只把被条件引用的字段取到栈上，保留黑板写回、数值精度与上下文缺失的行为。
use super::*;
use port::{action_blackboard as board, event_context_condition_executor as executor};

fn optional(h: &Heap, object: V, get: fn(&Heap, V) -> R) -> R {
    if object.is_nullish() {
        Ok(V::U)
    } else {
        get(h, object)
    }
}

fn notify_if(h: &Heap, context: V, callback: V, values: &[V]) -> R {
    if callback.is_nullish() {
        Ok(V::U)
    } else {
        h.bind_callback(callback, context).invoke(h, values)
    }
}

fn includes(h: &Heap, choices: V, value: V) -> bool {
    (0..h.collection_len(choices)).any(|i| h.eq(h.array_get(choices, i), value))
}

fn query_gameplay_tags(h: &Heap, owned: V, required: V, mode: V, exact: V) -> R {
    let owned = if owned.is_nullish() {
        h.array(Vec::new())
    } else {
        owned
    };
    crate::rule_bridge::query_tags(h, owned, required, mode, exact)
}

pub(crate) fn create_modifier_condition_runtime(
    h: &Heap,
    sequence: V,
    runtime: V,
    bind: V,
    state: V,
) -> R {
    let overrides = h.record(
        table::MODIFIER_OVERRIDES,
        &[V::U, h.array(Vec::new()), V::U, V::U],
    );
    let context =
        port::inherit_combat_operation_context(h, &[read::context(h, runtime)?, overrides])?;
    let action = port::combat_action_sequence_runtime::create_sequence(
        h,
        runtime,
        &[sequence, context, state],
    )?;
    let execute = h.function(execute_modifier, &[context, bind, action], V::U);
    Ok(h.record(
        table::MODIFIER_CONDITION,
        &[read::runtime_state(h, action)?, execute],
    ))
}

fn execute_modifier(h: &Heap, f: V, _this: V, args: &[V]) -> R {
    let context = h.capture(f, 0);
    let action = h.capture(f, 2);
    let previous = (
        read::action_input_targets(h, context)?,
        read::current_target(h, context)?,
        read::modifier_context(h, context)?,
    );
    let binding = h.bind_callback(h.capture(f, 1), V::U).invoke(h, args)?;
    let execute = || -> R {
        let target = read::target(h, binding)?;
        let targets = if target.is_nullish() {
            h.array(Vec::new())
        } else {
            h.array(vec![target])
        };
        write::action_input_targets(h, context, targets)?;
        write::current_target(h, context, target)?;
        write::modifier_context(h, context, read::context(h, binding)?)?;
        port::action_graph_execution::execute_instant(h, action, &[])
    };
    let result = execute();
    write::action_input_targets(h, context, previous.0)?;
    write::current_target(h, context, previous.1)?;
    write::modifier_context(h, context, previous.2)?;
    result
}

#[derive(Clone, Copy)]
struct Input {
    name: V,
    payload: V,
}

impl Input {
    fn load(h: &Heap, context: V) -> Result<Self, V> {
        let event = optional(h, context, read::event)?;
        Ok(Self {
            name: optional(h, event, read::event)?,
            payload: optional(h, event, read::payload)?,
        })
    }
    fn damage_cast(self, h: &Heap, context: V) -> R {
        let modifier = optional(h, context, read::modifier_context)?;
        let id = if optional(h, modifier, read::kind)? == k::DAMAGE {
            read::skill_cast_id(h, read::input(h, modifier)?)?
        } else if table::damage(self.name) {
            optional(
                h,
                read::skill_cast_info(h, self.payload)?,
                read::skill_cast_id,
            )?
        } else {
            return Ok(V::U);
        };
        Ok(if id.is_nullish() { V::num(0.) } else { id })
    }

    fn carries_origin(self) -> bool {
        matches!(
            self.name,
            k::ABILITY_ENTITY_SPAWNED
                | k::ABILITY_ENTITY_FINISHED
                | k::ABILITY_ENTITY_SELF_FINISHED
                | k::BEFORE_DAMAGE_ACTION
                | k::BEFORE_OUTPUT_DAMAGE
                | k::OUTPUT_DAMAGE
                | k::OUTPUT_CRITICAL_DAMAGE
        ) || table::buff(self.name)
            || table::physical(self.name)
            || table::infliction(self.name)
            || table::spell_burst(self.name)
    }
}

pub(crate) fn execute(h: &Heap, _owner: V, step: V, context: V) -> R {
    let input = Input::load(h, context)?;
    let kind = read::kind(h, step)?;
    let payload = input.payload;
    match kind {
        k::STORE_COLLECTED_BUFF_VALUE | k::MODIFY_COLLECTED_BUFF_VALUE => {
            if !matches!(
                input.name,
                k::COLLECT_ADDED_BUFF_BLACKBOARD | k::COLLECT_OUTPUT_BUFF_BLACKBOARD
            ) {
                return Ok(V::F);
            }
            let params = read::parameters(h, step)?;
            let key = read::key(h, params)?;
            let collected = read::blackboard(h, payload)?;
            let current = board::get_number(h, collected, &[key])?;
            if current == V::U {
                return Ok(V::F);
            }
            let local = read::blackboard(h, context)?;
            let current = current.number() as f32;
            if kind == k::STORE_COLLECTED_BUFF_VALUE {
                let out = read::output_key(h, params)?;
                let previous = board::get_number(h, local, &[out])?;
                let previous = if previous.is_nullish() {
                    0.
                } else {
                    previous.number() as f32
                };
                if (previous as f64 - current as f64).abs() > 1e-5 {
                    board::assign_dynamic(h, local, &[out, V::num(current as f64)])?;
                }
            } else {
                let read_value = |value| {
                    port::resolve_action_value_operand(h, &[value, local])
                        .map(|v| v.number() as f32)
                };
                let value = if h.truth(read::use_direct_value(h, params)?) {
                    read_value(read::direct_value(h, params)?)?
                } else {
                    rules::collected_value(
                        current,
                        read_value(read::multiplier(h, params)?)?,
                        read_value(read::addition(h, params)?)?,
                    )
                };
                board::assign_dynamic(h, collected, &[key, V::num(value as f64)])?;
                h.table_call(read::modified_keys(h, payload)?, "add", &[key])?;
            }
        }
        k::CHANGE_ORIGIN_SKILL_TO_EVENT_CONTEXT_SKILL => {
            if !table::skill(input.name) {
                return Ok(V::F);
            }
            let info = read::skill_cast_info(h, payload)?;
            if !h.truth(info) {
                return Ok(V::F);
            }
            notify_if(
                h,
                context,
                read::override_environment_skill_cast_info(h, context)?,
                &[info],
            )?;
        }
        k::TERMINATE_ADDING_BUFF => {
            if !h.truth(context) {
                return Err(h.error("terminateAddingBuff requires an action context"));
            }
            if matches!(
                input.name,
                k::BEFORE_ADDED_BUFF_BEFORE_IMMUNE | k::BEFORE_OUTPUT_BUFF_BEFORE_IMMUNE
            ) {
                write::is_terminated(h, read::termination(h, payload)?, V::T)?;
            }
        }
        _ => {
            let id = input.damage_cast(h, context)?;
            if id == V::U {
                return Ok(V::F);
            }
            let save = read::save_current_buff_damage_skill_cast_id(h, context)?;
            if save == V::U {
                return Ok(V::F);
            }
            h.bind_callback(save, context).invoke(h, &[id])?;
        }
    }
    Ok(V::T)
}

fn transferred_part(h: &Heap, dependencies: V, condition: V, context: V, input: Input) -> R {
    let transfer = optional(h, input.payload, read::part_transfer_info)?;
    if transfer == V::U {
        return Ok(V::F);
    }
    let id = h.map_value(
        read::main_body_to_part(h, transfer)?,
        read::current_main_body_id(h, transfer)?,
    );
    if id == V::U {
        return Ok(V::F);
    }
    let part = port::runtime_target_from_entity_id(h, &[id])?;
    let executor = read::entity_tags(h, dependencies)?;
    if !h.truth(executor) {
        return Err(h.error("transferred part requires an entity tag query"));
    }
    let selector = h.object(&[(k::KIND, k::INPUT_TARGET)]);
    let query = h.record(
        table::TAG_CONDITION,
        &[
            k::ENTITY_TAG_MATCH,
            selector,
            read::tag_query_type(h, condition)?,
            read::tags(h, condition)?,
        ],
    );
    let local = h.spread(h.object(&[]), context)?;
    h.define(
        local,
        k::ACTION_INPUT_TARGETS,
        port::single_target_list(h, &[part])?,
    );
    let matched = call::evaluate(h, executor)?.invoke(h, executor, &[query, local])?;
    let out = read::save_to_context_key(h, condition)?;
    if h.truth(matched) && out != V::U {
        let targets = read::target_context(h, context)?;
        if targets == V::U {
            return Err(h.error("transferred part output requires a target context"));
        }
        port::runtime_target_context::set(h, targets, &[out, h.array(vec![part])])?;
    }
    Ok(matched)
}

fn skill_type(h: &Heap, owner: V, condition: V, context: V, target: V, kind: V) -> R {
    if kind == V::U || !includes(h, read::skill_types(h, condition)?, kind) {
        return Ok(V::F);
    }
    let sub = read::normal_skill_sub_type(h, condition)?;
    if sub == V::U {
        Ok(V::T)
    } else {
        executor::matches_normal_skill_sub_type(h, owner, &[sub, target, context])
    }
}

fn damage_query(h: &Heap, condition: V, kind: V, damage: V) -> R {
    if kind == k::EVENT_DAMAGE_TYPE_IN {
        let ty = read::damage_type(h, damage)?;
        return Ok(V::bool(
            ty != V::U && includes(h, read::damage_types(h, condition)?, ty),
        ));
    }
    let tags = if kind == k::EVENT_DAMAGE_GAMEPLAY_TAGS_MATCH {
        let gameplay = read::gameplay_tags(h, damage)?;
        if gameplay == V::U || h.collection_len(gameplay) == 0 {
            return Ok(V::F);
        }
        gameplay
    } else {
        read::tags(h, damage)?
    };
    query_gameplay_tags(
        h,
        tags,
        read::tags(h, condition)?,
        read::r#match(h, condition)?,
        V::T,
    )
}

fn modifier_query(h: &Heap, condition: V, kind: V, modifier: V) -> R {
    let category = read::kind(h, modifier)?;
    let input = read::input(h, modifier)?;
    match (category, kind) {
        (k::DAMAGE, k::EVENT_SKILL_CAST_MATCHES_BUFF_SOURCE) => {
            let affix = read::get_buff_affix_skill_cast_id(h, modifier)?;
            if affix == V::U {
                return Err(h.error("damage modifier skill-cast check requires an explicit Buff affix skill cast identity"));
            }
            let expected = h.bind_callback(affix, V::U).invoke(h, &[])?;
            if expected == V::NULL {
                return Ok(V::F);
            }
            if !expected.is_num()
                || expected.number().fract() != 0.
                || !(0.0..=u32::MAX as f64).contains(&expected.number())
            {
                return Err(h.error("Buff affix skill cast identity must be a UInt32 or null"));
            }
            Ok(V::bool(
                expected.number() > 0. && h.eq(expected, read::skill_cast_id(h, input)?),
            ))
        }
        (
            k::DAMAGE,
            k::EVENT_DAMAGE_TYPE_IN
            | k::EVENT_DAMAGE_TAGS_MATCH
            | k::EVENT_DAMAGE_GAMEPLAY_TAGS_MATCH,
        ) => damage_query(h, condition, kind, input),
        (k::HEAL, k::EVENT_HEAL_TAGS_MATCH) | (k::POISE, k::EVENT_DAMAGE_TAGS_MATCH) => {
            query_gameplay_tags(
                h,
                read::tags(h, input)?,
                read::tags(h, condition)?,
                read::r#match(h, condition)?,
                V::T,
            )
        }
        _ => Ok(V::F),
    }
}

fn write_output(h: &Heap, context: V, key: V, next: f32, refresh: bool) -> R {
    let board = read::blackboard(h, context)?;
    let previous = port::read_required_action_number(h, &[board, key])?.number() as f32;
    if !rules::equal_output(previous, next) {
        board::assign_dynamic_unconditionally(h, board, &[key, V::num(next as f64)])?;
        if refresh {
            notify_if(
                h,
                context,
                read::refresh_current_buff_attribute_modifiers(h, context)?,
                &[],
            )?;
        }
    }
    Ok(V::T)
}

fn layers(h: &Heap, condition: V, context: V, input: Input, enhance: bool) -> R {
    let layers = if enhance {
        let finish = optional(h, context, read::buff_finish_context)?;
        if finish != V::U {
            read::layer_count(h, finish)?
        } else if matches!(
            input.name,
            k::BUFF_ENHANCE_CHANGED | k::BUFF_ABSORBED_FRAME_END | k::BUFF_CONSUMED_FRAME_END
        ) {
            read::layer_count(h, input.payload)?
        } else {
            return Ok(V::F);
        }
    } else if matches!(input.name, k::BUFF_CONSUMED | k::BUFF_ABSORBED) {
        read::layers(h, input.payload)?
    } else {
        return Ok(V::F);
    };
    if layers == V::U {
        return Ok(V::F);
    }
    let value = port::resolve_action_value_operand(
        h,
        &[read::value(h, condition)?, read::blackboard(h, context)?],
    )?;
    if !h.truth(port::compare_combat_numbers(
        h,
        &[layers, value, read::operator(h, condition)?],
    )?) {
        return Ok(V::F);
    }
    let key = read::output_key(h, condition)?;
    if h.truth(key) {
        write_output(h, context, key, layers.number() as f32, false)?;
    }
    Ok(V::T)
}

pub(crate) fn evaluate(h: &Heap, owner: V, condition: V, context: V) -> R {
    let dependencies = h.fixed(owner, executor::DEPENDENCIES);
    let kind = read::kind(h, condition)?;
    let input = Input::load(h, context)?;
    let Input { name, payload } = input;
    match kind {
        k::EVENT_TRANSFERRED_PART_TAGS_MATCH => {
            return transferred_part(h, dependencies, condition, context, input)
        }
        k::SKILL_INTERRUPT_REASON_IN => {
            return Ok(V::bool(
                name == k::SKILL_INTERRUPTED
                    && includes(h, read::reasons(h, condition)?, read::reason(h, payload)?),
            ))
        }
        k::EVENT_SKILL_TAGS_MATCH => {
            if name == V::U {
                return Ok(V::F);
            }
            let tags = if table::skill(name) {
                read::skill_tags(h, payload)?
            } else {
                let source = read::skill_cast_info(h, payload)?;
                if source.is_nullish() {
                    return Ok(V::F);
                }
                read::origin_skill_tags(h, source)?
            };
            return query_gameplay_tags(
                h,
                tags,
                read::tags(h, condition)?,
                read::tag_query_type(h, condition)?,
                V::T,
            );
        }
        k::SKILL_DAMAGE_TYPE_IN => {
            let skill = table::skill(name);
            let element = if skill {
                read::element(h, payload)?
            } else {
                optional(h, context, read::executing_skill_element)?
            };
            if element == V::U && (skill || optional(h, context, read::skill_cast_info)? != V::U) {
                return Err(h.error("skill element check is not supported for this skill"));
            }
            return Ok(V::bool(
                element != V::U && includes(h, read::damage_types(h, condition)?, element),
            ));
        }
        k::EVENT_DAMAGE_SKILL_CAST_RECORDED => {
            let id = input.damage_cast(h, context)?;
            return Ok(V::bool(
                id != V::U
                    && notify_if(
                        h,
                        context,
                        read::has_current_buff_damage_skill_cast_id(h, context)?,
                        &[id],
                    )? == V::T,
            ));
        }
        k::EVENT_SKILL_CAST_MATCHES_BUFF_SOURCE
        | k::EVENT_DAMAGE_TYPE_IN
        | k::EVENT_DAMAGE_TAGS_MATCH
        | k::EVENT_DAMAGE_GAMEPLAY_TAGS_MATCH
        | k::EVENT_HEAL_TAGS_MATCH => {
            let modifier = optional(h, context, read::modifier_context)?;
            if modifier != V::U {
                return modifier_query(h, condition, kind, modifier);
            }
        }
        k::EVENT_BUFF_FINISH_REASON_IN => {
            let finish = optional(h, context, read::buff_finish_context)?;
            if finish != V::U {
                return Ok(V::bool(includes(
                    h,
                    read::reasons(h, condition)?,
                    read::reason(h, finish)?,
                )));
            }
            if !matches!(
                name,
                k::FINISHED_BUFF | k::BUFF_ENDS_EARLY | k::BUFF_ENHANCE_CHANGED
            ) {
                return Ok(V::F);
            }
            let reason = read::reason(h, payload)?;
            return Ok(V::bool(
                reason != V::U && includes(h, read::reasons(h, condition)?, reason),
            ));
        }
        k::EVENT_ABILITY_ENTITY_FINISH_REASON_IN => {
            return Ok(V::bool(
                matches!(
                    name,
                    k::ABILITY_ENTITY_FINISHED | k::ABILITY_ENTITY_SELF_FINISHED
                ) && includes(
                    h,
                    read::reasons(h, condition)?,
                    read::finish_reason(h, payload)?,
                ),
            ))
        }
        k::CURRENT_SKILL_TYPE_IN => {
            let resolve = read::resolve_current_skill_type(h, dependencies)?;
            if resolve == V::U {
                return Err(h.error("currentSkillTypeIn requires an AbilitySystem resolver"));
            }
            let query = read::query_targets(h, dependencies)?;
            if !h.truth(context) || !h.truth(query) {
                return Err(h.error("current skill query requires action targets"));
            }
            let targets = h
                .bind_callback(query, dependencies)
                .invoke(h, &[read::target(h, condition)?, context])?;
            let target = port::first_runtime_entity_target(h, &[targets])?;
            if target == V::U {
                return Ok(V::F);
            }
            let id = port::runtime_target_entity_id(h, &[target])?;
            if id == V::U {
                return Ok(V::F);
            }
            let ty = h
                .bind_callback(resolve, dependencies)
                .invoke(h, &[id, context])?;
            return skill_type(h, owner, condition, context, id, ty);
        }
        k::ORIGIN_SKILL_TYPE_IN => {
            if !input.carries_origin() {
                return Ok(V::F);
            }
            let info = read::skill_cast_info(h, payload)?;
            if info == V::U {
                return Err(
                    h.error("originSkillTypeIn requires an event source skill cast identity")
                );
            }
            if info == V::NULL {
                return Ok(V::F);
            }
            let ty = read::origin_skill_type(h, info)?;
            return Ok(V::bool(
                ty != V::U && includes(h, read::skill_types(h, condition)?, ty),
            ));
        }
        k::EVENT_CONSUMED_BUFF_LAYER_COMPARE | k::EVENT_BUFF_ENHANCE_LAYER_COMPARE => {
            return layers(
                h,
                condition,
                context,
                input,
                kind == k::EVENT_BUFF_ENHANCE_LAYER_COMPARE,
            )
        }
        _ => {}
    }
    if name == V::U {
        return Err(h.error(&format!(
            "{} requires a combat event context",
            h.string(kind)
        )));
    }
    match kind {
        k::EVENT_PROJECTILE_PERFECT_DODGE_COOLDOWN_EQUALS => Ok(V::bool(
            name == k::BEFORE_HIT_BY_PROJECTILE
                && h.eq(
                    read::is_in_perfect_dodge_cooldown(h, payload)?,
                    read::value(h, condition)?,
                ),
        )),
        k::EVENT_PROJECTILE_IGNORE_IMMUNE_LEVEL_COMPARE => {
            if name != k::BEFORE_HIT_BY_PROJECTILE {
                return Ok(V::F);
            }
            port::compare_combat_numbers(
                h,
                &[
                    read::ignore_immune_level(h, payload)?,
                    read::value(h, condition)?,
                    read::operator(h, condition)?,
                ],
            )
        }
        k::EVENT_SKILL_TYPE_IN => {
            if !table::skill(name) {
                return Ok(V::F);
            }
            let ty = read::skill_type(h, payload)?;
            if ty == V::U {
                return Err(h.error("eventSkillTypeIn requires the current skill player type"));
            }
            skill_type(h, owner, condition, context, k::EVENT, ty)
        }
        k::EVENT_CUSTOM_ABILITY_NAME_MATCH => {
            if !table::custom(name)
                || read::event_name(h, payload)? != read::event_name(h, condition)?
            {
                return Ok(V::F);
            }
            let key = read::output_key(h, condition)?;
            if h.truth(key) {
                write_output(
                    h,
                    context,
                    key,
                    read::event_param(h, payload)?.number() as f32,
                    true,
                )?;
            }
            Ok(V::T)
        }
        k::EVENT_INFLICTION_ELEMENT_IN => {
            let ty = if table::infliction(name) || table::character_infliction(name) {
                read::element(h, payload)?
            } else if table::spell_burst(name) {
                port::spell_burst_element(h, &[read::burst_type(h, payload)?])?
            } else {
                return Ok(V::F);
            };
            if ty == V::U || !includes(h, read::elements(h, condition)?, ty) {
                return Ok(V::F);
            }
            let key = read::output_key(h, condition)?;
            if h.truth(key) {
                write_output(
                    h,
                    context,
                    key,
                    table::native_element(ty).number() as f32,
                    true,
                )?;
            }
            Ok(V::T)
        }
        k::EVENT_PHYSICAL_INFLICTION_TYPE_IN => {
            if !table::physical(name) {
                return Ok(V::F);
            }
            let ty = read::r#type(h, payload)?;
            if ty == V::U || !includes(h, read::types(h, condition)?, ty) {
                return Ok(V::F);
            }
            let key = read::output_key(h, condition)?;
            if key != V::U {
                let mapped = match ty {
                    k::AIRBORNE => 0.,
                    k::KNOCK_DOWN => 1.,
                    k::FRACTURE => 2.,
                    k::CRUSH => 3.,
                    _ => return Err(h.error("invalid physical infliction type")),
                };
                write_output(h, context, key, mapped, true)?;
            }
            Ok(V::T)
        }
        k::EVENT_SKILL_ID_IN => Ok(V::bool(
            table::skill(name)
                && includes(
                    h,
                    read::skill_ids(h, condition)?,
                    read::skill_id(h, payload)?,
                ),
        )),
        k::EVENT_SKILL_CAST_MATCHES_BUFF_SOURCE => {
            let expected = if read::executing_buff(h, context)? != V::U {
                let get = read::get_current_buff_affix_skill_cast_id(h, context)?;
                if get == V::U {
                    return Err(
                        h.error("skill-cast check requires the current Buff affix identity")
                    );
                }
                let id = h.bind_callback(get, context).invoke(h, &[])?;
                if h.eq(id, V::num(0.)) {
                    return Ok(V::F);
                }
                id
            } else {
                optional(h, read::skill_cast_info(h, context)?, read::skill_cast_id)?
            };
            Ok(V::bool(
                expected != V::U
                    && h.eq(
                        expected,
                        optional(h, read::skill_cast_info(h, payload)?, read::skill_cast_id)?,
                    ),
            ))
        }
        k::EVENT_BUFF_ID_MATCH | k::EVENT_BUFF_TAGS_MATCH => {
            if !table::buff(name) {
                return Ok(V::F);
            }
            let matched = if kind == k::EVENT_BUFF_ID_MATCH {
                includes(h, read::buff_ids(h, condition)?, read::buff_id(h, payload)?)
            } else {
                h.truth(query_gameplay_tags(
                    h,
                    read::buff_tags(h, payload)?,
                    read::buff_tags(h, condition)?,
                    read::r#match(h, condition)?,
                    V::F,
                )?)
            };
            if matched {
                let key = read::buff_id_output_key(h, condition)?;
                if key != V::U {
                    let values = h.object(&[(key, read::buff_id(h, payload)?)]);
                    board::assign(h, read::blackboard(h, context)?, &[values])?;
                }
            }
            Ok(V::bool(matched))
        }
        k::EVENT_BUFF_ENDED_EARLY => Ok(V::bool(
            matches!(name, k::FINISHED_BUFF | k::BUFF_ENDS_EARLY)
                && matches!(read::reason(h, payload)?, k::IGNITE | k::EARLY),
        )),
        k::EVENT_HEAL_TAGS_MATCH => {
            if !table::heal(name) {
                return Ok(V::F);
            }
            let tags = read::tags(h, payload)?;
            if tags.is_nullish() {
                return Ok(V::F);
            }
            query_gameplay_tags(
                h,
                tags,
                read::tags(h, condition)?,
                read::r#match(h, condition)?,
                V::T,
            )
        }
        k::EVENT_SP_GAIN_MATCH => {
            if !table::sp_gain(name) {
                return Ok(V::F);
            }
            let sources = read::sources(h, condition)?;
            let gains = read::gain_kinds(h, condition)?;
            Ok(V::bool(
                (sources == V::U || includes(h, sources, read::source(h, payload)?))
                    && (gains == V::U || includes(h, gains, read::gain_kind(h, payload)?)),
            ))
        }
        k::EVENT_OVERHEAL => {
            if !table::heal(name) {
                return Ok(V::F);
            }
            let requested = read::requested_healing(h, payload)?.number();
            let actual = read::actual_healing(h, payload)?.number();
            for (key, value) in [
                (read::over_heal_key(h, condition)?, requested - actual),
                (read::final_heal_key(h, condition)?, requested),
                (read::real_heal_key(h, condition)?, actual),
            ] {
                if h.truth(key) {
                    board::assign_dynamic_unconditionally(
                        h,
                        read::blackboard(h, context)?,
                        &[key, V::num(value as f32 as f64)],
                    )?;
                }
            }
            Ok(V::bool(requested > actual + 1e-5f32 as f64))
        }
        _ if table::kill(name) || table::damage(name) => damage_query(h, condition, kind, payload),
        _ => Ok(V::F),
    }
}
