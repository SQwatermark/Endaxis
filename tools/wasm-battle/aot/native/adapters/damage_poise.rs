//! 对应 #executePoise 与 PoiseCalculationContext。处理器只会读取两个标量，
//! 因此只冻结对应的定义、原值和修正列表。修正对象本身与正式的浅复制一样共享。
use super::*;
use port::{combat_attribute_set as set, combat_buff_container as container};

struct Scalar {
    key: V,
    source: V,
    fallback: f64,
    additional: Vec<V>,
}

impl Scalar {
    fn capture(h: &Heap, container: V, key: V, fallback: f64, effects: bool) -> Result<Self, V> {
        let mut source = h.fixed(container, container::ATTRIBUTES);
        if effects {
            let snapshot = set::new(h, &[])?;
            let state = h.fixed(source, set::STATE);
            let dest = h.fixed(snapshot, set::STATE);
            if attrs::has(h, source, key)? == V::T {
                for field in [
                    read::definitions as fn(&Heap, V) -> R,
                    read::raw_values,
                    read::modifiers_by_attribute,
                ] {
                    let item = h.map_value(field(h, state)?, key);
                    if item == V::U {
                        continue;
                    }
                    let value = if h.collection_name(item) == "Array" {
                        h.array(h.array_values(item))
                    } else {
                        item
                    };
                    h.table_call(field(h, dest)?, "set", &[key, value])?;
                }
            } else {
                set::define(h, snapshot, &[key, V::num(fallback), h.object(&[])])?;
            }
            source = snapshot;
        }
        Ok(Self {
            key,
            source,
            fallback,
            additional: Vec::new(),
        })
    }

    fn value(self, h: &Heap) -> R {
        if !self.additional.is_empty() {
            attrs::get_with_additional_modifiers(h, self.source, self.key, h.array(self.additional))
        } else if attrs::has(h, self.source, self.key)? == V::T {
            attrs::get(h, self.source, self.key, V::U)
        } else {
            Ok(V::num(self.fallback))
        }
    }
}

fn scalars(h: &Heap, receiver: Receiver, source: V, tags: V) -> Result<(V, V), V> {
    let attack = read::buffs(h, receiver.attacker)?;
    let defense = receiver.defender;
    let target = receiver.target;
    let panel = read::panel(h, receiver.attacker)?;
    let output = 1. + fallback_number(maybe(h, panel, read::stagger_damage_percent)?, 0.);
    let attacker = read::poise_modifiers(h, h.fixed(attack, container::STATE))?;
    let defender = read::poise_modifiers(h, h.fixed(defense, container::STATE))?;
    let active = h.collection_len(attacker) > 0 || h.collection_len(defender) > 0;
    let mut output = Scalar::capture(h, attack, k::POISE_DAMAGE_OUTPUT_SCALAR, output, active)?;
    let mut taken = Scalar::capture(h, defense, k::POISE_DAMAGE_TAKEN_SCALAR, 1., active)?;
    if active {
        for timing in [k::BEFORE_CALCULATION, k::AFTER_CALCULATION] {
            for (side, id, container, states) in [
                (k::ATTACKER, source, attack, attacker),
                (k::DEFENDER, target, defense, defender),
            ] {
                let bindings = h.fixed(container, container::POISE_BINDINGS);
                let mut condition_input = V::U;
                let mut cursor = h.local_iter(states)?;
                while let Some(state) = h.local_next(&mut cursor)? {
                    let modifier = h.map_value(bindings, state);
                    if !h.truth(modifier) {
                        return Err(h.error("active poise modifier binding is missing"));
                    }
                    let definition = read::definition(h, state)?;
                    if side != read::enabled_side(h, definition)? || id != read::owner_id(h, state)?
                    {
                        continue;
                    }
                    let condition = read::condition(h, modifier)?;
                    if h.truth(condition) {
                        if condition_input == V::U {
                            condition_input =
                                h.record(table::POISE_CONDITION, &[side, source, target, tags]);
                        }
                        if !h.truth(port::call::execute(h, condition)?.invoke(
                            h,
                            condition,
                            &[condition_input],
                        )?) {
                            continue;
                        }
                    }
                    let number_source = read::number_source(h, state)?;
                    for processor in list(h, read::processors(h, definition)?) {
                        if read::timing(h, processor)? != timing {
                            continue;
                        }
                        let values = read::values(h, processor)?;
                        let amount = port::resolve_buff_modifier_number(
                            h,
                            &[number_source, read::value(h, values)?, k::POISE],
                        )?;
                        let scalar = if read::side(h, processor)? == k::ATTACKER {
                            &mut output
                        } else {
                            &mut taken
                        };
                        scalar.additional.push(attrs::attribute_modifier_values(
                            h,
                            read::slot(h, values)?,
                            amount,
                        )?);
                    }
                }
            }
        }
    }
    Ok((output.value(h)?, taken.value(h)?))
}

pub(super) fn execute(
    h: &Heap,
    owner: V,
    receiver: Receiver,
    step: V,
    context: V,
    transfer_ratio: V,
) -> R {
    let params = read::parameters(h, step)?;
    let stagger = read::kind(h, step)? == k::DEAL_STAGGER;
    let value = if stagger {
        read::value(h, params)?
    } else {
        read::stagger(h, params)?
    };
    if value == V::U {
        return Ok(V::U);
    }
    let ports = h.fixed(owner, executor::DEPENDENCIES);
    if !stagger
        && h.truth(read::stagger_only_when_caster_controlled(h, params)?)
        && !h.truth(optional(
            h,
            ports,
            read::is_source_controlled(h, ports)?,
            &[],
        )?)
    {
        return Ok(V::U);
    }
    let scale = if stagger {
        read::value_multiplier(h, params)?
    } else {
        read::stagger_multiplier(h, params)?
    };
    let resolve = |v: V, message: &str| hits::action_value(h, context, v, || message.to_owned());
    let mut amount = resolve(value, "dynamic stagger value")?.number();
    if scale != V::U {
        amount *= resolve(scale, "dynamic stagger multiplier")?.number() as f32 as f64;
    }
    let source = read::source_operator_id(h, ports)?;
    let target = receiver.target;
    let tags = tags_or_empty(h, read::tags(h, params)?);
    let (output, taken) = scalars(h, receiver, source, tags)?;
    let damage = rules::poise_damage(amount, output.number(), taken.number())
        * fallback_number(transfer_ratio, 1.);
    if rules::negligible_poise(-damage) {
        return Ok(V::U);
    }
    let vitals = receiver.vitals;
    let clock = read::clock(h, ports)?;
    let receipt = read::receipt(h, ports)?;
    let record = |event, data| -> R {
        let entry = h.record(
            table::POISE_RECEIPT,
            &[
                read::frame(h, clock)?,
                read::time(h, clock)?,
                event,
                source,
                target,
                data,
            ],
        );
        port::call::record(h, receipt)?.invoke(h, receipt, &[entry])
    };
    // 按正式顺序共享可写修正对象；无监听器时仅保留本次结算用的标量。
    let requested = V::num(-damage);
    let before = [
        (source, k::BEFORE_OUTPUT_POISE_DAMAGE),
        (target, k::BEFORE_TAKE_POISE_DAMAGE),
    ];
    let mut packet = events::emit_deferred(
        h,
        receiver.env,
        &before[usize::from(transfer_ratio != V::U)..],
        false,
        || {
            Ok(h.record(
                table::POISE_MODIFIER,
                &[source, target, requested, V::num(0.), V::F, V::F],
            ))
        },
    )?;
    let state = resources::vitals_state(h, vitals)?;
    let (previous, poise_immune, has_poise) = resources::vitals(h, state, |s| {
        (V::num(s.poise), s.poise_immune, s.has_poise())
    });
    let delta = if packet == V::U {
        requested
    } else {
        read::final_delta(h, packet)?
    };
    let immune = delta.number() < 0.
        && poise_immune
        && (packet == V::U || !h.truth(read::ignore_poise_immune(h, packet)?));
    if packet != V::U {
        write::cancelled(h, packet, V::bool(immune))?;
    }
    let mut broken = V::F;
    let mut actual = V::num(0.);
    if !immune && has_poise {
        let old = resources::knot_count(h, state);
        actual = resources::apply_vitals_poise_delta(h, state, delta)?;
        if packet != V::U {
            write::actual_delta(h, packet, actual)?;
        }
        let notify = |event, packet: V| -> R {
            if packet != V::U {
                events::emit(h, receiver.env, target, event, packet)?;
                Ok(packet)
            } else {
                events::emit_deferred(h, receiver.env, &[(target, event)], false, || {
                    Ok(h.record(
                        table::POISE_MODIFIER,
                        &[source, target, delta, actual, V::F, V::F],
                    ))
                })
            }
        };
        let current = resources::knot_count(h, state);
        if current.number() > old.number() {
            record(k::POISE_KNOT_BROKEN, h.record(table::KNOT, &[old, current]))?;
            packet = notify(k::POISE_KNOT_BREAK, packet)?;
        }
        if (if packet == V::U {
            delta
        } else {
            read::final_delta(h, packet)?
        })
        .number()
            < 0.
        {
            packet = notify(k::TAKE_POISE_DAMAGE, packet)?;
        }
        broken = resources::begin_vitals_poise_break(h, state)?;
        if h.truth(broken) {
            if h.truth(receiver.enemy) {
                let source = if packet == V::U {
                    source
                } else {
                    read::source_id(h, packet)?
                };
                environment::begin_poise_break(h, receiver.env, &[source, receiver.enemy])?;
            }
            packet = notify(k::POISE_ZERO, packet)?;
        }
    }
    let (delta, actual, cancelled, ignore) = if packet == V::U {
        (delta, actual, V::bool(immune), V::F)
    } else {
        (
            read::final_delta(h, packet)?,
            read::actual_delta(h, packet)?,
            read::cancelled(h, packet)?,
            read::ignore_poise_immune(h, packet)?,
        )
    };
    let (current, immune_now, timer, broken_tag) = resources::vitals(h, state, |s| {
        (
            s.poise,
            s.poise_immune,
            s.poise_recovery_timer,
            s.has_poise_broken_tag,
        )
    });
    let data = h.record(
        table::POISE_DATA,
        &[
            V::num(amount),
            V::num(damage),
            delta,
            actual,
            previous,
            V::num(current),
            cancelled,
            V::bool(immune),
            V::bool(immune_now),
            ignore,
            broken,
            V::bool(resources::recovering(h, timer)),
            V::bool(broken_tag),
        ],
    );
    record(k::POISE_APPLIED, data)?;
    Ok(V::U)
}
