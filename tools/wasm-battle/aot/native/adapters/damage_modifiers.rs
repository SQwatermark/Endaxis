//! 对应 PlayerDamageContext、applyDamageModifier 和 CombatBuffContainer.applyDamageModifiers。
//! 条件动作可以同步改写容器，遍历活动修正时按 TS 顺序逐条取用当前绑定。
use super::*;
use hits::Packet;
use port::{combat_attribute_set as set, combat_buff as buff, combat_buff_container as container};
use snapshots::{Sample, Sources};

#[derive(Default)]
pub(super) struct Modifiers {
    instant: [bool; 2],
    pub scales: rules::Scales<{ table::ZONES.len() }>,
    pub value: f64,
    instant_details: Vec<(V, V, V)>,
    applied: Vec<V>,
    attributes: Vec<V>,
    scale_attributes: Vec<V>,
}

fn clear(h: &Heap, sources: Sources) -> Result<(), V> {
    set::clear_instant_modifiers(h, sources.attack_attributes, &[])?;
    set::clear_instant_modifiers(h, sources.defense_attributes, &[])?;
    Ok(())
}

enum Adjustment {
    Attribute(V, V, V),
    Scale(V, V),
    Multiply(V),
}

impl Modifiers {
    pub fn new() -> Self {
        Self {
            value: 1.,
            ..Default::default()
        }
    }

    pub fn dispose(&self, p: &Packet) -> Result<(), V> {
        if self.instant.contains(&true) {
            clear(p.h, p.sources)?;
        }
        Ok(())
    }

    fn modify(&mut self, h: &Heap, side: V, zone: V, addition: f64) -> Result<(), V> {
        let index = table::ZONES
            .iter()
            .position(|&key| key == zone)
            .ok_or_else(|| h.error("unknown damage scale zone"))?;
        self.scales
            .modify(side == k::DEFENDER, index, zone == k::PRODUCT, addition);
        Ok(())
    }

    fn instant(&mut self, p: &Packet, side: V, key: V, values: V, timing: V) -> Result<(), V> {
        let h = p.h;
        let owner = if side == k::ATTACKER {
            p.sources.attack_attributes
        } else {
            p.sources.defense_attributes
        };
        if attrs::has(h, owner, key)? != V::T {
            return Err(h.error(&format!(
                "instant attribute '{}' is not available on the {} side",
                h.string(key),
                h.string(side)
            )));
        }
        let source = h.get(h.global(table::ATTRIBUTE_MODIFIER_SOURCES), k::INSTANT)?;
        let modifier = attrs::create_combat_attribute_modifier(h, key, values, source, timing)?;
        set::add_modifier(h, owner, &[modifier])?;
        self.instant[usize::from(side == k::DEFENDER)] = true;
        Ok(())
    }

    fn remember(&mut self, item: V, side: V, key: V) {
        if key == V::HOLE {
            self.applied.push(item)
        } else {
            self.instant_details.push((side, key, item))
        }
    }

    fn direct(&mut self, p: &Packet, side: V, result: Adjustment) -> Result<(), V> {
        if p.kind == k::FIXED && matches!(result, Adjustment::Scale(..)) {
            return Ok(());
        }
        let h = p.h;
        let owner = or(maybe(h, p.operation, read::action_owner_id)?, p.source);
        let action = or(
            maybe(h, p.operation, read::execution_action_id)?,
            read::source_action_id(h, p.ports)?,
        );
        let (id, binding) = if p.buff == V::U {
            (V::HOLE, V::HOLE)
        } else {
            (
                read::buff_id(h, p.buff)?,
                h.record(
                    table::BUFF_IDENTITY,
                    &[
                        read::buff_owner_id(h, p.buff)?,
                        read::buff_instance_id(h, p.buff)?,
                    ],
                ),
            )
        };
        let (kind, key, slot, value, zone, addition) = match result {
            Adjustment::Attribute(key, slot, value) => {
                (k::ATTRIBUTE, key, slot, value, V::HOLE, V::HOLE)
            }
            Adjustment::Scale(zone, addition) => {
                (k::DAMAGE_SCALE, V::HOLE, V::HOLE, V::HOLE, zone, addition)
            }
            Adjustment::Multiply(_) => unreachable!(),
        };
        self.remember(
            h.record(
                table::DIRECT_MODIFIER,
                &[
                    kind, owner, action, id, binding, side, key, slot, value, zone, addition,
                ],
            ),
            side,
            key,
        );
        Ok(())
    }

    pub fn direct_attributes(&mut self, p: &Packet) -> Result<(), V> {
        let h = p.h;
        for modifier in list(h, read::instant_attribute_modifiers(h, p.params)?) {
            let key = read::attribute(h, modifier)?;
            let slot = read::slot(h, modifier)?;
            let side = read::target_side(h, modifier)?;
            let value = p.action_value(read::value(h, modifier)?, || {
                format!("instant attribute {}", h.string(key))
            })?;
            if value.number() != table::slot_identity(slot).number() {
                self.direct(p, side, Adjustment::Attribute(key, slot, value))?;
            }
            self.instant(
                p,
                side,
                key,
                attrs::attribute_modifier_values(h, slot, value)?,
                read::attribute_timing(h, modifier)?,
            )?;
        }
        Ok(())
    }

    pub fn inject(&mut self, p: &Packet, sample: &Sample) -> Result<(), V> {
        let h = p.h;
        let staggered = resources::vitals(h, resources::vitals_state(h, p.receiver.vitals)?, |s| {
            s.has_poise_broken_tag
        });
        for field in p.plan.fields() {
            if field.key == k::DAMAGE_TO_STAGGERED_ENEMY_INCREASE && !staggered {
                continue;
            }
            let addition = if field.side == k::ATTACKER {
                sample.attacker.scales[field.index]
            } else {
                sample.defender.scales[field.index]
            };
            self.modify(h, field.side, field.zone, addition)?;
            if p.kind != k::FIXED {
                self.record(h, sample, field.side, field.key, field.zone)?;
            }
        }
        for modifier in list(h, read::instant_damage_scale_modifiers(h, p.params)?) {
            let side = read::side(h, modifier)?;
            let zone = read::zone(h, modifier)?;
            let addition = p.action_value(read::addition(h, modifier)?, || {
                format!("instant damage scale {}/{}", h.string(side), h.string(zone))
            })?;
            if addition.number() != 0. {
                self.direct(p, side, Adjustment::Scale(zone, addition))?;
            }
            self.modify(h, side, zone, addition.number())?;
        }
        Ok(())
    }

    fn record_buff(
        &mut self,
        h: &Heap,
        container: V,
        buff: V,
        side: V,
        adjustment: Adjustment,
    ) -> Result<(), V> {
        let id = h.fixed(buff, buff::INSTANCE_ID);
        if h.map_value(h.fixed(container, container::MEMBER_BINDINGS), id) == V::U {
            return Ok(());
        }
        let definition = read::id(h, h.fixed(buff, buff::DEFINITION))?;
        let mut mult = V::HOLE;
        let mut zone = V::HOLE;
        let mut addition = V::HOLE;
        let mut key = V::HOLE;
        let mut slot = V::HOLE;
        let mut value = V::HOLE;
        let kind = match adjustment {
            Adjustment::Scale(z, a) => {
                zone = z;
                addition = a;
                k::DAMAGE_SCALE
            }
            Adjustment::Attribute(k, s, v) => {
                key = k;
                slot = s;
                value = v;
                k::ATTRIBUTE
            }
            Adjustment::Multiply(m) => {
                mult = m;
                k::MULTIPLY_VALUE
            }
        };
        let stacks = if definition == k::BUFF_COMMON_AFFIXES_SKILLIMBUE_ATK
            && kind == k::DAMAGE_SCALE
            && zone == k::COMBO
        {
            V::num(1.)
        } else {
            V::HOLE
        };
        let reference = read::reference(h, buff)?;
        let action = read::source_action_id(h, h.fixed(buff, buff::STATE))?;
        self.remember(
            h.record(
                table::BUFF_MODIFIER,
                &[
                    reference,
                    definition,
                    h.fixed(buff, buff::SOURCE_ID),
                    action,
                    side,
                    kind,
                    mult,
                    zone,
                    addition,
                    key,
                    slot,
                    value,
                    stacks,
                ],
            ),
            side,
            key,
        );
        Ok(())
    }

    fn side(&mut self, p: &Packet, timing: V, side: V) -> Result<(), V> {
        let h = p.h;
        let container = p.sources.container(side);
        let active = read::damage_modifiers(h, h.fixed(container, container::STATE))?;
        if h.collection_len(active) == 0 {
            return Ok(());
        }
        let bindings = h.fixed(container, container::DAMAGE_BINDINGS);
        let id = if side == k::ATTACKER {
            p.source
        } else {
            p.target
        };
        let mut condition_input = V::U;
        let mut cursor = h.local_iter(active)?;
        while let Some(state) = h.local_next(&mut cursor)? {
            let binding = h.map_value(bindings, state);
            if binding == V::U {
                return Err(h.error("active damage modifier binding is missing"));
            }
            let definition = read::definition(h, state)?;
            if side != read::enabled_side(h, definition)? || id != read::owner_id(h, state)? {
                continue;
            }
            let condition = read::condition(h, read::modifier(h, binding)?)?;
            if condition != V::U {
                if condition_input == V::U {
                    condition_input = h.record(
                        table::MODIFIER_CONDITION,
                        &[
                            side,
                            p.source,
                            p.target,
                            p.skill_cast_id,
                            p.kind,
                            p.tags,
                            p.gameplay_tags,
                        ],
                    );
                }
                if !h.truth(port::call::execute(h, condition)?.invoke(
                    h,
                    condition,
                    &[condition_input],
                )?) {
                    continue;
                }
            }
            let source = read::number_source(h, state)?;
            let buff = read::buff(h, binding)?;
            for processor in list(h, read::processors(h, definition)?) {
                match read::kind(h, processor)? {
                    k::MULTIPLY_VALUE
                        if read::timing(h, processor)? == timing
                            && list(h, read::target_health_types(h, processor)?)
                                .any(|v| v == k::NORMAL) =>
                    {
                        let scale = read::scale(h, processor)?;
                        self.value *= scale.number();
                        if scale.number() != 1. {
                            self.record_buff(
                                h,
                                container,
                                buff,
                                side,
                                Adjustment::Multiply(scale),
                            )?;
                        }
                    }
                    k::DAMAGE_SCALE if timing == k::AFTER_CALCULATION => {
                        let addition = port::resolve_buff_modifier_number(
                            h,
                            &[source, read::addition(h, processor)?, k::DAMAGE, V::num(0.)],
                        )?;
                        let target = read::side(h, processor)?;
                        let zone = read::zone(h, processor)?;
                        self.modify(h, target, zone, addition.number())?;
                        if p.kind != k::FIXED && addition.number() != 0. {
                            self.record_buff(
                                h,
                                container,
                                buff,
                                target,
                                Adjustment::Scale(zone, addition),
                            )?;
                        }
                    }
                    k::INSTANT_ATTRIBUTE if timing == k::BEFORE_CALCULATION => {
                        let target = read::target_side(h, processor)?;
                        let key = read::attribute(h, processor)?;
                        let mut values = read::values(h, processor)?;
                        if h.contains(k::SLOT, values) {
                            let value = port::resolve_buff_modifier_number(
                                h,
                                &[source, read::value(h, values)?, k::DAMAGE],
                            )?;
                            values =
                                attrs::attribute_modifier_values(h, read::slot(h, values)?, value)?;
                        }
                        self.instant(
                            p,
                            target,
                            key,
                            values,
                            read::attribute_timing(h, processor)?,
                        )?;
                        for slot in table::SLOTS {
                            let value = h.get(values, slot)?;
                            if value.number() != table::slot_identity(slot).number() {
                                self.record_buff(
                                    h,
                                    container,
                                    buff,
                                    target,
                                    Adjustment::Attribute(key, slot, value),
                                )?;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    pub fn apply(&mut self, p: &Packet, timing: V, sample: &mut Sample) -> Result<(), V> {
        let before = timing == k::BEFORE_CALCULATION;
        let frozen = if before { [false; 2] } else { self.instant };
        let outcome = (|| {
            self.side(p, timing, k::ATTACKER)?;
            self.side(p, timing, k::DEFENDER)?;
            sample.refresh(p.h, p.sources, &p.plan, frozen)
        })();
        if outcome.is_err() || !before {
            self.instant = [false; 2];
        }
        clear(p.h, p.sources)?;
        outcome
    }

    pub fn record(
        &mut self,
        h: &Heap,
        sample: &Sample,
        side: V,
        attribute: V,
        zone: V,
    ) -> Result<(), V> {
        let details = if side == k::ATTACKER {
            &sample.attacker.details
        } else {
            &sample.defender.details
        };
        let mut append = |item, fresh| -> Result<(), V> {
            if zone == V::U {
                self.attributes.push(item);
            } else {
                let detail = if fresh {
                    item
                } else {
                    h.spread(h.object(&[]), item)?
                };
                h.define(detail, k::ZONE, zone);
                self.scale_attributes.push(detail);
            }
            Ok(())
        };
        for detail in details {
            if detail.key == attribute && detail.is_effective() {
                append(detail.materialize(h, side)?, true)?;
            }
        }
        for &(owner, key, item) in &self.instant_details {
            if owner == side && key == attribute {
                append(item, false)?;
            }
        }
        Ok(())
    }

    pub fn publish(&mut self, p: &Packet) -> R {
        let h = p.h;
        let captured = maybe(h, p.snapshot, read::attack_modifiers)?;
        // 只在一次命中的结算点拼装引用顺序，已知无修正的输入不再分配空数组。
        let mut out = if captured.is_nullish() {
            std::mem::take(&mut self.applied)
        } else {
            let mut frozen = Vec::with_capacity(h.collection_len(captured) + self.applied.len());
            for item in list(h, captured) {
                if read::value(h, item)?.number()
                    != table::slot_identity(read::slot(h, item)?).number()
                {
                    frozen.push(item);
                }
            }
            frozen.append(&mut self.applied);
            frozen
        };
        out.append(&mut self.attributes);
        out.append(&mut self.scale_attributes);
        Ok(if out.is_empty() { V::U } else { h.array(out) })
    }
}
