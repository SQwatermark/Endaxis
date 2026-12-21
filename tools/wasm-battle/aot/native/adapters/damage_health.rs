//! 命中结算和部位转伤共用生命扣减。在有实际监听者时才把栈上的结算快照投影为事件对象。
use super::*;
use table::field;

pub(super) struct Identity {
    pub producer: V,
    pub marks: V,
    pub key: V,
    pub hit_id: V,
}

impl Identity {
    pub fn resolve(
        h: &Heap,
        ports: V,
        step: V,
        context: V,
        source: V,
        target: V,
        cast: V,
        tags: V,
    ) -> Result<Self, V> {
        let producer = identity::producer(h, context, source, read::source_action_id(h, ports)?)?;
        let supports = V::bool(any_tag(h, tags, &[k::CAN_BREAK_WEAKNESS]));
        let marks = optional(
            h,
            ports,
            read::resolve_hit_marks(h, ports)?,
            &[producer, source, target, supports],
        )?;
        let key = read::key(h, step)?;
        let mut hit_id = read::hit_id(h, step)?;
        if hit_id.is_nullish() {
            hit_id = if cast != V::U && key != V::U {
                identity::hit_id(h, cast, key)?
            } else {
                V::U
            };
        }
        Ok(Self {
            producer,
            marks,
            key,
            hit_id,
        })
    }
}

#[derive(Clone, Copy)]
pub(super) enum Destination {
    Standard(Receiver),
    Drain {
        env: V,
        target: V,
        vitals: V,
        ports: V,
    },
}

pub(super) struct Hit {
    pub ports: V,
    pub source: V,
    pub kind: V,
    pub tags: V,
    pub gameplay: V,
    pub part: V,
    pub transfer: V,
    pub skill: V,
    pub cast: V,
    pub can_die: V,
    pub identity: Identity,
    pub result: rules::Formula,
    pub triggers: bool,
    pub multiplier: V,
    pub modifiers: V,
    pub detail: V,
}

// 原值和吸收后数值有不同的结果对象。同阶段的双方事件各有载荷，但共用该阶段的结果。
struct EventResult {
    values: rules::Formula,
    object: V,
}
impl EventResult {
    fn new(values: rules::Formula) -> Self {
        Self {
            values,
            object: V::U,
        }
    }
    fn object(&mut self, h: &Heap) -> V {
        if self.object == V::U {
            self.object = formula(h, self.values);
        }
        self.object
    }
}

impl Hit {
    fn record(
        &self,
        h: &Heap,
        target: V,
        value: V,
        burst: V,
        change: resources::HealthDamage,
    ) -> R {
        let result = self.result;
        let from = if self.part == V::U {
            V::HOLE
        } else {
            h.map_value(read::main_body_to_part(h, self.part)?, target)
        };
        let base = [
            from,
            self.kind,
            value,
            V::num(result.value),
            V::num(change.actual),
            V::num(change.current),
            V::bool(result.critical),
            V::num(result.critical_multiplier),
            V::num(result.defense),
            V::num(result.resistance),
            V::num(result.weakness_shelter),
            V::num(result.extension),
            V::num(result.ignite),
            V::num(result.physical),
        ];
        let data = if self.kind == k::LIFE_DRAIN {
            let data = h.spread(h.record(table::DAMAGE_DATA, &base), self.detail)?;
            for (key, value) in [
                (k::SPELL_BURST_TYPE, burst),
                (k::STEP_KEY, self.identity.key),
                (k::CAST_ID, self.cast),
                (k::HIT_ID, self.identity.hit_id),
            ] {
                if value != V::U {
                    h.define(data, key, value);
                }
            }
            data
        } else {
            // 在消费回调内回填生命值和最后四个标签槽位，不读写另一个中间对象。
            h.write(self.detail, |data| {
                let Data::Record(table::FULL_DAMAGE, slots) = data else {
                    unreachable!("invalid hit detail")
                };
                slots[..base.len()].copy_from_slice(&base);
                slots[field::SPELL_BURST_TYPE] = defined(burst);
                slots[field::STEP_KEY] = defined(self.identity.key);
                slots[field::CAST_ID] = defined(self.cast);
                slots[field::HIT_ID] = defined(self.identity.hit_id);
            });
            self.detail
        };
        let clock = read::clock(h, self.ports)?;
        let receipt = read::receipt(h, self.ports)?;
        let tags = if h.collection_len(self.tags) > 0 {
            self.tags
        } else {
            V::HOLE
        };
        let modifiers = if !self.modifiers.is_nullish() && h.collection_len(self.modifiers) > 0 {
            self.modifiers
        } else {
            V::HOLE
        };
        let entry = h.record(
            table::RECEIPT,
            &[
                defined(self.identity.producer),
                read::frame(h, clock)?,
                read::time(h, clock)?,
                k::DAMAGE_APPLIED,
                tags,
                modifiers,
                self.source,
                target,
                defined(self.multiplier),
                data,
            ],
        );
        // 法术爆发和 Buff 触发的伤害有专用回执包装器，保留接收者。
        port::call::record(h, receipt)?.invoke(h, receipt, &[entry, k::TAKE])
    }

    fn payload(&self, h: &Heap, target: V, result: &mut EventResult, executing: V, actual: V) -> V {
        h.record(
            table::PAYLOAD,
            &[
                defined(self.skill),
                defined(self.part),
                self.source,
                target,
                self.kind,
                self.tags,
                self.gameplay,
                result.object(h),
                V::bool(self.triggers),
                defined(executing),
                defined(actual),
            ],
        )
    }

    pub fn settle(self, h: &Heap, destination: Destination) -> R {
        let (env, target, vitals) = match destination {
            Destination::Standard(rcv) => {
                if h.truth(rcv.enemy) && any_tag(h, self.tags, &[k::POWER_ATTACK]) {
                    port::poise_break_buff_runtime::consume_finisher(
                        h,
                        read::poise_break_buffs(h, rcv.enemy)?,
                        &[],
                    )?;
                }
                (rcv.env, rcv.target, rcv.vitals)
            }
            Destination::Drain {
                env,
                target,
                vitals,
                ..
            } => (env, target, vitals),
        };
        let burst = spell_burst_type_from_damage_tags(h, self.tags)?;
        let executing = read::executing_skill_id(h, self.ports)?;
        let stagger = maybe(h, self.identity.marks, read::weakness_break_stagger)?;
        let mut initial = EventResult::new(self.result);
        events::emit_deferred(h, env, &[(target, k::BEFORE_TAKE_DAMAGE)], false, || {
            Ok(self.payload(h, target, &mut initial, V::U, V::U))
        })?;
        events::emit_deferred(
            h,
            env,
            &[(self.source, k::BEFORE_OUTPUT_DAMAGE)],
            false,
            || Ok(self.payload(h, target, &mut initial, executing, V::U)),
        )?;
        let initial_value = V::num(self.result.value);
        let amount = match destination {
            Destination::Standard(rcv) => port::combat_buff_container::absorb_damage(
                h,
                rcv.defender,
                &[self.kind, initial_value],
            )?,
            Destination::Drain { ports, .. } => h
                .bind_callback(read::absorb_damage(h, ports)?, ports)
                .invoke(h, &[target, initial_value])?,
        };
        let mut applied = EventResult::new(rules::Formula {
            value: amount.number(),
            ..self.result
        });
        let change = apply_health(
            h,
            env,
            self.source,
            vitals,
            amount,
            self.can_die,
            || Ok(self.payload(h, target, &mut applied, V::U, V::U)),
            |change| self.record(h, target, amount, burst, change),
        )?;
        let actual = V::num(change.actual);
        events::emit_deferred(h, env, &[(target, k::TAKE_DAMAGE)], self.triggers, || {
            Ok(self.payload(h, target, &mut applied, V::U, actual))
        })?;
        if stagger != V::U {
            optional(
                h,
                self.ports,
                read::emit_weakness_break(h, self.ports)?,
                &[self.source, target, stagger],
            )?;
        }
        events::emit_deferred(
            h,
            env,
            &[(self.source, k::OUTPUT_DAMAGE)],
            self.triggers,
            || Ok(self.payload(h, target, &mut applied, executing, actual)),
        )?;

        // 部位仍在场才同步吸收前的伤害，只广播击杀事件，不再记一次命中。
        if self.transfer != V::U
            && h.truth(
                h.bind_callback(read::is_alive(h, self.transfer)?, self.transfer)
                    .invoke(h, &[])?,
            )
        {
            apply_health(
                h,
                env,
                self.source,
                read::vitals(h, self.transfer)?,
                initial_value,
                V::T,
                || {
                    Ok(h.record(
                        table::PART_PAYLOAD,
                        &[
                            self.source,
                            read::part_id(h, self.transfer)?,
                            self.kind,
                            self.tags,
                            self.gameplay,
                            initial.object(h),
                            self.skill,
                            executing,
                        ],
                    ))
                },
                |_| Ok(V::U),
            )?;
        }
        Ok(V::U)
    }
}

fn apply_health(
    h: &Heap,
    env: V,
    source: V,
    vitals: V,
    amount: V,
    can_die: V,
    mut payload: impl FnMut() -> R,
    record: impl FnOnce(resources::HealthDamage) -> R,
) -> Result<resources::HealthDamage, V> {
    let allowed = can_die == V::U || h.truth(can_die);
    let may_kill = allowed
        && rules::may_kill(
            allowed,
            resources::vitals(h, resources::vitals_state(h, vitals)?, |s| s.health),
            amount.number(),
        );
    if !may_kill {
        return resources::take_damage_with(h, vitals, amount, record);
    }
    let before = events::emit_deferred(
        h,
        env,
        &[(source, k::BEFORE_KILL_ENTITY)],
        false,
        &mut payload,
    )?;
    let change = resources::take_damage_with(h, vitals, amount, record)?;
    if change.current == 0. {
        events::emit_deferred(h, env, &[(source, k::AFTER_KILL_ENTITY)], false, || {
            if before == V::U {
                payload()
            } else {
                Ok(before)
            }
        })?;
    }
    Ok(change)
}
