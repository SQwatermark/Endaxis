//! 派生身份仍使用正式 JSON 元组。计数留在会话原来的 Map，恢复入口可沿用原有校验和最大序号规则。
use super::*;
use crate::battle::targets::{decode, Target};
use crate::strings::quote;
use port::hit_identity_index as index;

pub(crate) fn operation_producer(h: &Heap, context: V, action: V) -> R {
    producer(
        h,
        context,
        maybe(h, action, read::owner_id)?,
        maybe(h, action, read::action_id)?,
    )
}

pub(super) fn producer(h: &Heap, context: V, fallback_owner: V, fallback_id: V) -> R {
    let global = maybe(h, context, read::executing_global_buff)?;
    if global != V::U {
        return Ok(h.record(
            table::GLOBAL_REF,
            &[k::GLOBAL_BUFF, read::instance_id(h, global)?],
        ));
    }
    let buff = maybe(h, context, read::executing_buff)?;
    if buff != V::U {
        return Ok(h.record(
            table::BUFF_REF,
            &[
                k::BUFF,
                read::buff_owner_id(h, buff)?,
                read::buff_instance_id(h, buff)?,
            ],
        ));
    }
    let entity = maybe(h, context, read::action_owner_ability_entity)?;
    if entity != V::U {
        return Ok(entity);
    }
    let owner = or(maybe(h, context, read::action_owner_id)?, fallback_owner);
    let id = or(maybe(h, context, read::execution_action_id)?, fallback_id);
    Ok(if owner == V::U || id == V::U {
        V::U
    } else {
        h.record(table::ACTION_REF, &[k::ACTION, owner, id])
    })
}

// 身份字段限于字符串和序号，无需分配短命的嵌套数组。
fn tuple(h: &Heap, out: &mut String, fields: &[V]) {
    out.push('[');
    for (i, &field) in fields.iter().enumerate() {
        if i != 0 {
            out.push(',')
        }
        if field.is_str() {
            quote(out, &h.text(field))
        } else if field.is_num() && field.number().is_finite() {
            out.push_str(&h.number_text(field.number()))
        } else {
            out.push_str("null")
        }
    }
    out.push(']');
}

pub(crate) fn combat_object_key(h: &Heap, object: V) -> R {
    let kind = read::kind(h, object)?;
    let mut out = String::with_capacity(48);
    match kind {
        k::OPERATOR => tuple(h, &mut out, &[kind, read::operator_id(h, object)?]),
        k::GOD_ENTITY => tuple(h, &mut out, &[kind]),
        k::ENEMY => tuple(h, &mut out, &[kind, read::enemy_id(h, object)?]),
        k::SPATIAL_POINT => tuple(h, &mut out, &[kind, read::point_id(h, object)?]),
        k::ABILITY_ENTITY | k::GLOBAL_BUFF => {
            tuple(h, &mut out, &[kind, read::instance_id(h, object)?])
        }
        k::BUFF => tuple(
            h,
            &mut out,
            &[
                kind,
                read::owner_id(h, object)?,
                read::instance_id(h, object)?,
            ],
        ),
        k::ACTION => tuple(
            h,
            &mut out,
            &[
                kind,
                read::owner_id(h, object)?,
                read::action_id(h, object)?,
            ],
        ),
        k::RECEIPT => tuple(h, &mut out, &[kind, read::sequence(h, object)?]),
        k::MODIFIER => tuple(
            h,
            &mut out,
            &[kind, read::sequence(h, object)?, read::index(h, object)?],
        ),
        _ => return Ok(V::U),
    }
    Ok(h.str(&out))
}

fn root(h: &Heap, fields: &[V]) -> V {
    let mut out = String::with_capacity(80);
    out.push('[');
    tuple(h, &mut out, fields);
    out.push(']');
    h.str(&out)
}

pub(crate) fn root_identity(h: &Heap, object: V) -> R {
    let kind = read::kind(h, object)?;
    Ok(match kind {
        k::ACTION => root(
            h,
            &[
                kind,
                read::owner_id(h, object)?,
                read::action_id(h, object)?,
            ],
        ),
        k::OPERATOR => root(h, &[kind, read::operator_id(h, object)?]),
        k::ENEMY => root(h, &[kind, read::enemy_id(h, object)?]),
        k::GOD_ENTITY => root(h, &[k::BATTLE]),
        _ => V::U,
    })
}

pub(super) fn hit_id(h: &Heap, cast: V, key: V) -> R {
    if !(cast.is_str() || cast.is_num()) || !(key.is_str() || key.is_num()) {
        return port::derive_hit_id(h, &[cast, key]);
    }
    let mut out = String::with_capacity(64);
    tuple(h, &mut out, &[cast, key]);
    Ok(h.str(&out))
}

fn owner(h: &Heap, state: V, id: V) -> R {
    if id.is_str() {
        match decode(id, &h.text(id)) {
            Ok(Target::Ability(instance)) => {
                let mut out = String::with_capacity(36);
                tuple(h, &mut out, &[k::ABILITY_ENTITY, V::num(instance)]);
                return Ok(h.map_value(h.fixed(state, index::OBJECTS), h.str(&out)));
            }
            Ok(_) => return Ok(id),
            Err(_) => {}
        }
    }
    // 非法实体 ID 由正式解析器给出相同的错误类型和文本。
    port::runtime_target_from_entity_id(h, &[id])?;
    Ok(id)
}

// 直接技能命中可在同一缓冲区写入根和子节点；已有派生对象仍通过正式的对象表回查。
enum Parent {
    Action(V, V),
    Root(V, V),
    Object(V),
}
impl Parent {
    fn begin(self, h: &Heap) -> String {
        match self {
            Self::Object(key) => {
                let parent = h.text(key);
                let mut out = String::with_capacity(parent.len() + 96);
                out.push_str(&parent[..parent.len() - 1]);
                out
            }
            _ => {
                let mut out = String::with_capacity(172);
                out.push('[');
                match self {
                    Self::Action(source, action) => {
                        tuple(h, &mut out, &[k::ACTION, source, action])
                    }
                    Self::Root(k::BATTLE, _) => tuple(h, &mut out, &[k::BATTLE]),
                    Self::Root(kind, id) => tuple(h, &mut out, &[kind, id]),
                    Self::Object(_) => unreachable!(),
                }
                out
            }
        }
    }
}

fn origin(h: &Heap, state: V, object: V) -> Result<Option<Parent>, V> {
    if object == V::U {
        return Ok(None);
    }
    let kind = read::kind(h, object)?;
    Ok(match kind {
        k::ACTION => {
            let source = owner(h, state, read::owner_id(h, object)?)?;
            if source == V::U {
                return Ok(None);
            }
            Some(Parent::Action(source, read::action_id(h, object)?))
        }
        k::GOD_ENTITY => Some(Parent::Root(k::BATTLE, V::U)),
        k::ENEMY => Some(Parent::Root(kind, read::enemy_id(h, object)?)),
        k::OPERATOR => Some(Parent::Root(kind, read::operator_id(h, object)?)),
        _ => {
            let key = h.map_value(
                h.fixed(state, index::OBJECTS),
                combat_object_key(h, object)?,
            );
            (key != V::U).then_some(Parent::Object(key))
        }
    })
}

fn next(h: &Heap, state: V, parent: Parent, fields: [V; 3]) -> R {
    let counts = h.fixed(
        h.fixed(state, index::OCCURRENCES),
        port::derived_object_occurrences::COUNTS,
    );
    let mut out = parent.begin(h);
    out.push(',');
    tuple(h, &mut out, &fields);
    out.push(']');
    let group = h.str(&out);
    let count = or(h.map_value(counts, group), V::num(0.0)).number();
    h.table_call(counts, "set", &[group, V::num(count + 1.0)])?;
    out.truncate(out.len() - 2);
    out.push(',');
    out.push_str(&h.number_text(count));
    out.push_str("]]");
    Ok(h.str(&out))
}

pub(crate) fn observe_creation(h: &Heap, state: V, entry: V) -> R {
    let subject = read::subject(h, entry)?;
    if !h.truth(subject) {
        return Ok(V::U);
    }
    let event = read::event(h, entry)?;
    let kind = read::kind(h, subject)?;
    let data = read::data(h, entry)?;
    let definition = match event {
        k::ABILITY_ENTITY_SPAWNED if kind == k::ABILITY_ENTITY => {
            maybe(h, data, read::ability_entity_id)?
        }
        k::PROJECTILE_LAUNCHED if kind == k::ABILITY_ENTITY => maybe(h, data, read::projectile_id)?,
        k::BUFF_CREATED if kind == k::BUFF => maybe(h, data, read::buff_id)?,
        k::GLOBAL_BUFF_CREATED if kind == k::GLOBAL_BUFF => maybe(h, data, read::buff_id)?,
        _ => return Ok(V::U),
    };
    let id = if kind == k::BUFF {
        read::owner_id(h, subject)?
    } else {
        read::source_id(h, entry)?
    };
    if !definition.is_str() || !h.truth(definition) || id == V::U {
        return Ok(V::U);
    }
    let parent = origin(h, state, read::produced_by(h, entry)?)?;
    let source = owner(h, state, id)?;
    if let Some(parent) = parent.filter(|_| source != V::U) {
        let key = combat_object_key(h, subject)?;
        let child = next(h, state, parent, [kind, definition, source])?;
        h.table_call(h.fixed(state, index::OBJECTS), "set", &[key, child])?;
    }
    Ok(V::U)
}

pub(crate) fn next_hit(h: &Heap, state: V, producer: V, attacker: V, defender: V) -> R {
    let Some(parent) = origin(h, state, producer)? else {
        return Ok(V::U);
    };
    let attacker = owner(h, state, attacker)?;
    let defender = owner(h, state, defender)?;
    if attacker == V::U || defender == V::U {
        return Ok(V::U);
    }
    next(h, state, parent, [k::HIT, attacker, defender])
}
