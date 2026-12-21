//! 伤害公式的输入与输出都是本次命中的快照。消耗生命和失衡时仍通过当前实例发布回执与同步事件。
use super::super::battle::damage as rules;
use super::damage_ports as port;
use super::damage_tables as table;
use super::{events, resources, Heap, R, V};
use crate::Data;
use port::{
    keys as k, player_damage_operation_executor as executor, read,
    standard_player_damage_environment as environment, write,
};

#[path = "damage_health.rs"]
mod health;
#[path = "damage_hits.rs"]
mod hits;
#[path = "damage_identity.rs"]
mod identity;
#[path = "damage_modifiers.rs"]
mod modifiers;
#[path = "damage_poise.rs"]
mod poise;
#[path = "damage_snapshots.rs"]
mod snapshots;
use super::buff_attributes as attrs;
pub(super) use identity::{
    combat_object_key, next_hit, observe_creation, operation_producer, root_identity,
};
pub(super) use snapshots::prepare;

fn maybe(h: &Heap, receiver: V, reader: fn(&Heap, V) -> R) -> R {
    if receiver.is_nullish() {
        Ok(V::U)
    } else {
        reader(h, receiver)
    }
}

fn or(value: V, fallback: V) -> V {
    if value.is_nullish() {
        fallback
    } else {
        value
    }
}

fn list(h: &Heap, value: V) -> impl Iterator<Item = V> + '_ {
    let n = if value.is_nullish() {
        0
    } else {
        h.collection_len(value)
    };
    (0..n).map(move |i| h.array_get(value, i))
}

fn fallback_number(value: V, default: f64) -> f64 {
    if value.is_nullish() {
        default
    } else {
        value.number()
    }
}

fn range(h: &Heap, message: &str) -> V {
    let error = h.error(message);
    h.define(error, k::NAME, k::RANGE_ERROR);
    error
}

fn defined(value: V) -> V {
    if value == V::U {
        V::HOLE
    } else {
        value
    }
}

fn raw(kind: V) -> bool {
    matches!(kind, k::LIFE_DRAIN | k::FIXED)
}

fn optional(h: &Heap, receiver: V, callback: V, args: &[V]) -> R {
    if callback.is_nullish() {
        Ok(V::U)
    } else {
        h.bind_callback(callback, receiver).invoke(h, args)
    }
}

pub(super) fn calculate_breaking_attack_value(h: &Heap, input: V) -> R {
    Ok(V::num(rules::breaking_attack(
        read::attack(h, input)?.number(),
        read::target_damage_taken_multiplier(h, input)?.number(),
        read::attack_scale(h, input)?.number(),
        read::calculation_multiplier(h, input)?.number(),
    )))
}

fn attack(h: &Heap, input: V) -> Result<rules::Attack, V> {
    let kind = read::damage_type(h, input)?;
    let value = read::final_attack_value(h, input)?.number();
    if raw(kind) {
        return Ok(rules::Attack::raw(value));
    }
    Ok(rules::Attack {
        raw: false,
        value,
        rate: read::critical_rate(h, input)?.number(),
        sample: read::critical_sample(h, input)?.number(),
        critical_increase: read::critical_damage_increase(h, input)?.number(),
        defense: rules::defense_multiplier(kind == k::TRUE, read::defense(h, input)?.number()),
        resistance: rules::resistance_multiplier(
            table::resistance_attributes(kind)[0] != V::U,
            read::resistance_percent(h, input)?.number(),
            read::damage_taken_multiplier(h, input)?.number(),
        ),
        weakness: read::weakness_damage_multiplier(h, input)?.number(),
        shelter: read::shelter_damage_multiplier(h, input)?.number(),
        extension: read::runtime_extension_multiplier(h, input)?.number(),
        ignite: if h.truth(read::applies_ignite_damage_multiplier(h, input)?) {
            read::ignite_damage_multiplier(h, input)?.number()
        } else {
            1.0
        },
        physical: if h.truth(read::applies_physical_infliction_damage_multiplier(
            h, input,
        )?) {
            read::physical_infliction_damage_multiplier(h, input)?.number()
        } else {
            1.0
        },
    })
}

fn formula(h: &Heap, result: rules::Formula) -> V {
    h.record(
        table::FORMULA,
        &[
            V::num(result.value),
            V::bool(result.critical),
            V::num(result.critical_multiplier),
            V::num(result.defense),
            V::num(result.resistance),
            V::num(result.weakness_shelter),
            V::num(result.extension),
            V::num(result.ignite),
            V::num(result.physical),
        ],
    )
}

pub(super) fn calculate_player_active_damage(h: &Heap, input: V, forced: V) -> R {
    let forced = (!forced.is_nullish()).then(|| h.truth(forced));
    let result = attack(h, input)?
        .calculate(forced)
        .map_err(|e| range(h, e))?;
    Ok(formula(h, result))
}

fn any_tag(h: &Heap, tags: V, group: &[V]) -> bool {
    (0..h.collection_len(tags)).any(|i| group.contains(&h.array_get(tags, i)))
}

fn burst(tag: V) -> V {
    match tag {
        k::FIRE_BURST => k::FIRE,
        k::ELECTRIC_BURST => k::PULSE,
        k::CRYO_BURST => k::CRYST,
        k::NATURE_BURST => k::NATURAL,
        _ => V::U,
    }
}

pub(super) fn reaction_damage_kind(h: &Heap, tags: V) -> R {
    if (0..h.collection_len(tags)).any(|i| burst(h.array_get(tags, i)) != V::U) {
        Ok(k::SPELL_BURST)
    } else if any_tag(h, tags, table::PHYSICAL_INFLICTION_TAGS) {
        Ok(k::PHYSICAL_INFLICTION)
    } else {
        Ok(V::U)
    }
}

pub(super) fn spell_burst_type_from_damage_tags(h: &Heap, tags: V) -> R {
    let mut found = V::U;
    for i in 0..h.collection_len(tags) {
        let kind = burst(h.array_get(tags, i));
        if kind == V::U {
            continue;
        }
        if found != V::U && found != kind {
            return Ok(V::U);
        }
        found = kind;
    }
    Ok(found)
}

fn classifications(h: &Heap, tags: V) -> impl Iterator<Item = V> {
    const ORDER: [V; 12] = [
        k::NORMAL_ATTACK,
        k::NORMAL_SKILL,
        k::COMBO_SKILL,
        k::ULTIMATE_SKILL,
        k::FIRE_BURST,
        k::ELECTRIC_BURST,
        k::CRYO_BURST,
        k::NATURE_BURST,
        k::FIRE_ABNORMAL,
        k::ELECTRIC_ABNORMAL,
        k::CRYO_ABNORMAL,
        k::NATURE_ABNORMAL,
    ];
    let mut selected = [false; ORDER.len()];
    for tag in list(h, tags) {
        let kind = match tag {
            k::POWER_ATTACK | k::PLUNGING_ATTACK | k::DASH_ATTACK => k::NORMAL_ATTACK,
            k::FIRE_ABNORMAL_INITIAL => k::FIRE_ABNORMAL,
            k::SHATTER => k::CRYO_ABNORMAL,
            tag => tag,
        };
        if let Some(index) = ORDER.iter().position(|&tag| tag == kind) {
            selected[index] = true;
        }
    }
    ORDER
        .into_iter()
        .zip(selected)
        .filter_map(|(tag, present)| present.then_some(tag))
}

// 一次技能持有默认接收者；每次选中其他目标时只在 Rust 栈上重绑目标相关的状态。
#[derive(Clone, Copy)]
struct Receiver {
    target: V,
    env: V,
    attacker: V,
    enemy: V,
    defender: V,
    vitals: V,
}

impl Receiver {
    fn resolve(h: &Heap, env: V, attacker: V, target: V, step: V) -> Result<Self, V> {
        let enemy = h.map_value(h.fixed(env, environment::ENEMIES), target);
        if enemy == V::U && step != V::U {
            let params = read::parameters(h, step)?;
            if read::kind(h, step)? == k::DEAL_STAGGER
                || read::stagger(h, params)? != V::U
                || read::calculation(h, params)? == k::BREAKING_ATTACK
            {
                return Err(h.error(&format!(
                    "unsupported damage route for '{}'",
                    h.string(target)
                )));
            }
        }
        let defender = maybe(h, enemy, read::buffs)?;
        let defender = if defender.is_nullish() {
            environment::entity_buff_container(h, env, &[target])?
        } else {
            defender
        };
        let vitals = maybe(h, enemy, read::vitals)?;
        let vitals = if vitals.is_nullish() {
            environment::require_operator_vitals(h, env, &[target])?
        } else {
            vitals
        };
        Ok(Self {
            env,
            attacker,
            target,
            enemy,
            defender,
            vitals,
        })
    }

    fn load(h: &Heap, ports: V) -> Result<Self, V> {
        let record = read::damage_attributes(h, ports)?;
        Ok(h.read(record, |object| {
            let Data::Record(table::SOURCES, slots) = object else {
                unreachable!("invalid damage ports")
            };
            Self {
                target: slots[0],
                env: slots[1],
                attacker: slots[2],
                enemy: slots[3],
                defender: slots[4],
                vitals: slots[5],
            }
        }))
    }

    fn lifecycle(self, h: &Heap, id: V, read_flag: fn(&Heap, V) -> R) -> R {
        let enemy = h.map_value(h.fixed(self.env, environment::ENEMIES), id);
        let lifecycle = maybe(h, enemy, read::lifecycle)?;
        Ok(or(maybe(h, lifecycle, read_flag)?, V::T))
    }
}

pub(super) fn damage_target_ports(h: &Heap, env: V, attacker: V, target: V, step: V) -> R {
    let receiver = Receiver::resolve(h, env, attacker, target, step)?;
    Ok(h.record(
        table::SOURCES,
        &[
            target,
            env,
            attacker,
            receiver.enemy,
            receiver.defender,
            receiver.vitals,
        ],
    ))
}

fn tags_or_empty(h: &Heap, value: V) -> V {
    if value.is_nullish() {
        h.array(Vec::new())
    } else {
        value
    }
}

fn before_action(h: &Heap, env: V, ports: V, step: V, operation: V, source: V) -> R {
    events::emit_deferred(h, env, &[(source, k::BEFORE_DAMAGE_ACTION)], false, || {
        let params = read::parameters(h, step)?;
        let gameplay = if read::kind(h, step)? == k::DEAL_DAMAGE {
            read::gameplay_tags(h, params)?
        } else {
            V::U
        };
        let info = or(
            maybe(h, operation, read::skill_cast_info)?,
            read::skill_cast_info(h, ports)?,
        );
        Ok(h.record(
            table::PREPARATION,
            &[
                source,
                port::resolve_operation_part_transfer_info(h, &[operation])?,
                tags_or_empty(h, read::tags(h, params)?),
                tags_or_empty(h, gameplay),
                or(info, V::NULL),
            ],
        ))
    })
}

pub(super) fn execute(h: &Heap, owner: V, step: V, context: V, data: V) -> R {
    let kind = read::kind(h, step)?;
    let params = read::parameters(h, step)?;
    if kind == k::DEAL_DAMAGE && read::damage_type(h, params)? == k::LIFE_DRAIN {
        return hits::life_drain(h, owner, step, context);
    }
    let attacker = executor::attacker_executor(h, owner, &[step, context])?;
    if attacker != owner {
        return execute(h, attacker, step, context, data);
    }
    let snapshot = if kind == k::DEAL_DAMAGE && read::take_attack_snapshot(h, params)? == V::T {
        read::snapshot(h, port::require_operation_state(h, &[data, kind])?)?
    } else {
        V::U
    };
    let ports = h.fixed(owner, executor::DEPENDENCIES);
    let receiver = Receiver::load(h, ports)?;
    let source = read::source_operator_id(h, ports)?;
    let query = port::explicit_damage_query(h, &[step])?;
    if h.truth(query) {
        if !h.truth(context) {
            return Err(h.error("damage query requires an action context"));
        }
        // 显式查询先取目标集合再通知。命中前逐一复查存活与来源，不因先前目标成功而短路。
        let targets = executor::query_targets(h, owner, &[query, context])?;
        before_action(h, receiver.env, ports, step, context, source)?;
        let mut succeeded = false;
        let mut cursor = h.local_iter(targets)?;
        while let Some(target) = h.local_next(&mut cursor)? {
            let id = port::runtime_target_entity_id(h, &[target])?;
            if id == V::U {
                continue;
            }
            // 查询后，具体命中只读黑板、归属及转伤信息，不再对 actionInputTargets 做二次查询。
            succeeded |= h.truth(execute_target(
                h, owner, receiver, step, target, id, context, snapshot,
            )?);
        }
        return Ok(V::bool(read::always_next(h, params)? != V::F || succeeded));
    }
    before_action(h, receiver.env, ports, step, context, source)?;
    let target = if read::target(h, params)? == k::ENEMY
        && h.truth(context)
        && h.truth(read::query_targets(h, ports)?)
    {
        let query = h.object(&[(k::KIND, k::FIXED), (k::TARGET, k::ENEMY)]);
        h.array_get(executor::query_targets(h, owner, &[query, context])?, 0)
    } else {
        let default = read::resolve_default_damage_target(h, ports)?;
        if h.truth(default) {
            h.bind_callback(default, ports).invoke(h, &[])?
        } else {
            port::runtime_target_from_entity_id(h, &[read::target_id(h, ports)?])?
        }
    };
    if target == V::U {
        Ok(V::F)
    } else {
        execute_target(
            h,
            owner,
            receiver,
            step,
            target,
            port::runtime_target_entity_id(h, &[target])?,
            context,
            snapshot,
        )
    }
}

fn execute_target(
    h: &Heap,
    owner: V,
    bound: Receiver,
    step: V,
    target: V,
    id: V,
    context: V,
    snapshot: V,
) -> R {
    let ports = h.fixed(owner, executor::DEPENDENCIES);
    if id == V::U || optional(h, ports, read::target_exists(h, ports)?, &[target])? == V::F {
        return Ok(V::bool(
            read::always_next(h, read::parameters(h, step)?)? != V::F,
        ));
    }
    if bound.lifecycle(h, id, read::alive)? == V::F {
        return Ok(V::F);
    }
    let mut transfer = V::U;
    if !matches!(read::kind(h, target)?, k::ENEMY | k::OPERATOR) && id != bound.target {
        transfer = optional(
            h,
            ports,
            read::resolve_shared_damage_transfer(h, ports)?,
            &[target],
        )?;
        if transfer == V::U {
            return Err(h.error("damage target requires a supported main-body damage route"));
        }
    }
    let main = if transfer.is_nullish() {
        V::U
    } else {
        read::main_body_id(h, transfer)?
    };
    let receiver = if main.is_nullish() { id } else { main };
    let receiver = if receiver == bound.target {
        bound
    } else {
        Receiver::resolve(h, bound.env, bound.attacker, receiver, step)?
    };
    hits::apply_hit(h, owner, receiver, step, context, transfer, snapshot)
}
