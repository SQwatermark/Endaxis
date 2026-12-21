//! 对应 PlayerDamageOperationExecutor.#applyHit。每个接收者持有一份独立的包，
//! 重入时嵌套命中不会覆盖外层暂存的属性、随机样本、乘区或来源。
use super::*;
use modifiers::Modifiers;
use snapshots::{attack_keys, AttackDetail, Plan, Sample, Sources};
use table::field;

pub(super) struct Packet<'a> {
    pub h: &'a Heap,
    owner: V,
    pub ports: V,
    pub receiver: Receiver,
    step: V,
    pub params: V,
    pub operation: V,
    transfer: V,
    pub snapshot: V,
    pub source: V,
    pub target: V,
    pub kind: V,
    pub tags: V,
    pub gameplay_tags: V,
    part: V,
    skill_info: V,
    pub skill_cast_id: V,
    cast: V,
    skill_type: V,
    pub buff: V,
    pub sources: Sources,
    pub plan: Plan,
}

pub(super) struct Calculation {
    base: f64,
    pub scale: V,
    pub source_key: V,
    pub calculation: V,
    pub factor: V,
}

impl Calculation {
    fn simple(base: f64, scale: V) -> Self {
        Self {
            base,
            scale,
            source_key: V::U,
            calculation: V::U,
            factor: V::U,
        }
    }
    fn scaled(h: &Heap, base: f64, scale: V) -> Result<Self, V> {
        Ok(Self {
            base,
            scale: read::attack_scale(h, scale)?,
            source_key: read::attack_scale_source_key(h, scale)?,
            calculation: read::attack_scale_calculation(h, scale)?,
            factor: read::skill_setting_factor(h, scale)?,
        })
    }
}

struct ResultData {
    result: rules::Hit,
    can_crit: bool,
    forced: V,
    identity: health::Identity,
    reaction: V,
    ratio: V,
    final_attack: f64,
    scale: f64,
    level_factor: bool,
}

pub(super) fn action_value(h: &Heap, operation: V, value: V, label: impl FnOnce() -> String) -> R {
    if value.is_num() {
        return Ok(value);
    }
    if operation == V::U {
        return Err(h.error(&format!("{} requires an action blackboard", label())));
    }
    port::resolve_action_value_operand(h, &[value, read::blackboard(h, operation)?])
}

pub(super) fn attack_scale(h: &Heap, params: V, operation: V) -> Result<Calculation, V> {
    let input = read::attack_scale(h, params)?;
    let scale = action_value(h, operation, input, || "dynamic damage scale".into())?;
    let key = if input.is_num() {
        V::U
    } else {
        port::value_input_blackboard_key(h, &[input])?
    };
    if key == V::U {
        return Ok(Calculation::simple(0., scale));
    }
    let board = read::blackboard(h, operation)?;
    Ok(Calculation {
        base: 0.,
        scale,
        source_key: key,
        calculation: port::action_blackboard::get_value_calculation(h, board, &[key])?,
        factor: port::action_blackboard::get_arts_intensity_factor(h, board, &[key])?,
    })
}

enum BaseSource<'a> {
    Standard(&'a mut Modifiers, &'a Sample),
    Drain { ports: V, source: V, target: V },
}

fn calculate(
    h: &Heap,
    params: V,
    operation: V,
    snapshot: V,
    source: BaseSource<'_>,
) -> Result<Calculation, V> {
    let kind = read::calculation(h, params)?;
    let operand = |value, label: &str| action_value(h, operation, value, || label.to_owned());
    if kind == k::DEFINITE {
        let value = read::calculation_value(h, params)?;
        if value == V::U {
            return Err(h.error("definite damage requires calculationValue"));
        }
        let amount = operand(value, "definite damage value")?.number();
        let scale = read::calculation_value_scale(h, params)?;
        let scale = if scale == V::U {
            1.
        } else {
            operand(scale, "definite damage scale")?.number() as f32 as f64
        };
        return Ok(Calculation::simple(amount * scale, V::U));
    }
    if read::take_attack_snapshot(h, params)? == V::T {
        if snapshot == V::U {
            return Err(h.error("attack snapshot was not prepared"));
        }
        return Calculation::scaled(h, read::base_value(h, snapshot)?.number(), snapshot);
    }
    let mut scale = attack_scale(h, params, operation)?;
    let amount = scale.scale;
    let attribute = kind == k::ATTRIBUTE;
    let defender = attribute && read::attribute_source(h, params)? == k::TARGET;
    let key = if attribute {
        read::calculation_attribute(h, params)?
    } else {
        k::ATK
    };
    let value = match &source {
        BaseSource::Standard(_, sample) => {
            if defender {
                sample.defender.calculation
            } else {
                sample.attacker.calculation
            }
        }
        BaseSource::Drain {
            ports,
            source,
            target,
        } => {
            let id = if defender { *target } else { *source };
            let input = if key.is_nullish() { h.str("") } else { key };
            h.bind_callback(read::read_attribute(h, *ports)?, *ports)
                .invoke(h, &[id, input])?
        }
    };
    if attribute {
        if value == V::U {
            let name = if key.is_nullish() {
                String::new()
            } else {
                h.string(key)
            };
            return Err(h.error(&format!(
                "damage calculation attribute '{}' is missing",
                name
            )));
        }
        let addition = operand(
            or(read::calculation_addition(h, params)?, V::num(0.)),
            "dynamic damage calculation addition",
        )?;
        if key != V::U {
            if let BaseSource::Standard(mods, sample) = source {
                mods.record(
                    h,
                    sample,
                    if defender { k::DEFENDER } else { k::ATTACKER },
                    key,
                    V::U,
                )?;
            }
        }
        return Ok(Calculation::simple(
            value.number() * amount.number() + addition.number(),
            amount,
        ));
    }
    let BaseSource::Standard(mods, sample) = source else {
        return Ok(Calculation::simple(
            value.number() * amount.number(),
            amount,
        ));
    };
    attack_keys(sample.attacker.detail, |key| {
        mods.record(h, sample, k::ATTACKER, key, V::U)
    })?;
    if kind == k::BREAKING_ATTACK {
        return Ok(Calculation::simple(
            rules::breaking_attack(
                sample.attacker.attack,
                sample.defender.breaking,
                amount.number(),
                fallback_number(read::calculation_multiplier(h, params)?, 1.),
            ),
            amount,
        ));
    }
    scale.base = sample.attacker.attack * amount.number();
    Ok(scale)
}

impl Packet<'_> {
    pub fn action_value(&self, v: V, label: impl FnOnce() -> String) -> R {
        action_value(self.h, self.operation, v, label)
    }

    fn resolve(&self, mods: &mut Modifiers, sample: &Sample) -> Result<ResultData, V> {
        let h = self.h;
        let ports = self.ports;
        let fixed = self.kind == k::FIXED;
        let scale = if fixed { 1. } else { mods.scales.total() };
        let final_attack = if fixed {
            mods.value
        } else {
            mods.value * scale
        };
        let runtime = optional(
            h,
            ports,
            read::resolve_non_random_runtime_snapshot(h, ports)?,
            &[self.step],
        )?;
        let reaction = reaction_damage_kind(h, self.tags)?;
        let identity = health::Identity::resolve(
            h,
            ports,
            self.step,
            self.operation,
            self.source,
            self.target,
            self.cast,
            self.tags,
        )?;
        let a = &sample.attacker;
        let d = &sample.defender;
        let can_crit = !fixed && read::can_critical(h, ports)? != V::F;
        let forced = if can_crit {
            maybe(h, identity.marks, read::hit_critical_override)?
        } else {
            V::U
        };
        let expected = read::random_mode(h, ports)? == k::EXPECTED;
        let extension = fallback_number(maybe(h, runtime, read::runtime_extension_multiplier)?, 1.);
        let ignite = h.truth(maybe(h, runtime, read::applies_ignite_damage_multiplier)?)
            || any_tag(h, self.tags, table::IGNITE_DAMAGE_TAGS);
        let physical = h.truth(maybe(
            h,
            runtime,
            read::applies_physical_infliction_damage_multiplier,
        )?) || any_tag(h, self.tags, table::PHYSICAL_INFLICTION_TAGS);
        let critical_sample = if !expected && can_crit && a.critical > 0.00001 {
            let samples = read::critical_samples(h, ports)?;
            let input = h.record(table::SAMPLE, &[self.source, defined(self.cast)]);
            port::call::next_critical_sample(h, samples)?
                .invoke(h, samples, &[input])?
                .number()
        } else {
            0.
        };
        let attack = if fixed {
            rules::Attack::raw(final_attack)
        } else {
            for key in [
                k::CRITICAL_RATE,
                k::CRITICAL_DAMAGE_INCREASE,
                k::WEAKNESS_DAMAGE_MULTIPLIER,
            ] {
                mods.record(h, sample, k::ATTACKER, key, V::U)?;
            }
            if ignite {
                mods.record(h, sample, k::ATTACKER, k::IGNITE_DAMAGE_SCALAR, V::U)?;
            }
            if physical {
                mods.record(
                    h,
                    sample,
                    k::ATTACKER,
                    k::PHYSICAL_INFLICTION_DAMAGE_SCALAR,
                    V::U,
                )?;
            }
            mods.record(h, sample, k::DEFENDER, k::SHELTER_DAMAGE_MULTIPLIER, V::U)?;
            if d.resistance != V::U {
                mods.record(h, sample, k::DEFENDER, d.resistance, V::U)?;
            }
            rules::Attack {
                raw: false,
                value: final_attack,
                rate: a.critical,
                sample: critical_sample,
                critical_increase: a.critical_damage,
                defense: rules::defense_multiplier(self.kind == k::TRUE, d.defense),
                resistance: rules::resistance_multiplier(d.resistance != V::U, d.percent, d.taken),
                weakness: a.weakness,
                shelter: d.shelter,
                extension,
                ignite: if ignite { a.ignite } else { 1. },
                physical: if physical { a.physical } else { 1. },
            }
        };
        let ratio = maybe(h, self.transfer, read::damage_ratio)?;
        let result = attack
            .resolve(
                can_crit,
                (!forced.is_nullish()).then(|| h.truth(forced)),
                expected,
                fallback_number(ratio, 1.),
            )
            .map_err(|error| range(h, error))?;
        Ok(ResultData {
            result,
            can_crit,
            forced,
            identity,
            reaction,
            ratio,
            final_attack,
            scale,
            level_factor: !fixed && (ignite || physical),
        })
    }

    fn detail(
        &self,
        mods: &Modifiers,
        sample: &Sample,
        calc: &Calculation,
        data: &ResultData,
        attack: f64,
        detail: Option<AttackDetail>,
        level: V,
    ) -> Result<(V, V), V> {
        let h = self.h;
        let fixed = self.kind == k::FIXED;
        let kind = read::calculation(h, self.params)?;
        let standard = matches!(kind, V::U | k::STANDARD);
        let factor = if standard && data.reaction != V::U {
            calc.factor
        } else {
            V::U
        };
        let separate = maybe(h, factor, read::base_value)?;
        let base = or(separate, calc.scale);
        let matches = |v: V| v != V::U && rules::same_scale(v.number(), base.number());
        let source_matches = standard && base != V::U && matches(calc.scale);
        let multiplier = if source_matches && matches(maybe(h, calc.calculation, read::result)?) {
            calc.calculation
        } else if separate != V::U {
            port::skill_setting_base_calculation(h, &[calc.calculation, separate])?
        } else {
            V::U
        };
        let a = &sample.attacker;
        let d = &sample.defender;
        let finisher = if kind == k::BREAKING_ATTACK {
            d.breaking
        } else {
            1.
        };
        let unscaled = calc.base * data.scale;
        let calculation_multiplier = if unscaled.abs() <= f64::EPSILON {
            1.
        } else {
            data.final_attack / unscaled
        };
        let damage = data.result.result;
        let direct = calculation_multiplier
            * damage.weakness_shelter
            * damage.extension
            * fallback_number(data.ratio, 1.);
        let mut out = [V::HOLE; table::COUNT];
        if self.transfer != V::U {
            out[field::DAMAGE_TRANSFER_MULTIPLIER] = data.ratio;
        }
        if self.buff != V::U {
            out[field::BUFF_ID] = read::buff_id(h, self.buff)?;
            out[field::BUFF_OWNER_ID] = read::buff_owner_id(h, self.buff)?;
            out[field::BUFF_INSTANCE_ID] = read::buff_instance_id(h, self.buff)?;
        }
        out[field::SOURCE_ACTION_ID] = defined(read::source_action_id(h, self.ports)?);
        out[field::SKILL_TYPE] = defined(self.skill_type);
        if kind != k::DEFINITE {
            out[field::ATTACK] = V::num(attack);
            if let Some(detail) = detail {
                detail.freeze(attack, &mut out);
            }
        }
        if self.snapshot != V::U {
            out[field::USES_ATTACK_SNAPSHOT] = V::T;
            out[field::CURRENT_ATTACK] = V::num(a.attack);
        }
        out[field::BASE_DAMAGE] = V::num(if separate != V::U {
            attack * separate.number()
        } else if finisher == 0. {
            calc.base
        } else {
            calc.base / finisher
        });
        if h.truth(factor) && separate != V::U {
            out[field::ARTS_INTENSITY_MULTIPLIER] = read::multiplier(h, factor)?;
            out[field::ARTS_INTENSITY] = defined(read::intensity(h, factor)?);
            out[field::ADDITIONAL_SCALE_MULTIPLIER] =
                or(read::additional_multiplier(h, factor)?, V::num(1.));
        }
        if finisher != 1. {
            out[field::FINISHER_MULTIPLIER] = V::num(finisher);
        }
        out[field::REACTION_DAMAGE_KIND] = defined(data.reaction);
        if h.truth(data.identity.marks) {
            out[field::HIT_IDENTITY] = defined(read::hit_identity(h, data.identity.marks)?);
            out[field::HIT_CRITICAL_OVERRIDE] = or(data.forced, V::NULL);
            out[field::CAN_BREAK_WEAKNESS] =
                defined(read::can_break_weakness(h, data.identity.marks)?);
            out[field::BREAKS_WEAKNESS] = defined(read::breaks_weakness(h, data.identity.marks)?);
            out[field::WEAKNESS_BREAK_STAGGER] =
                defined(read::weakness_break_stagger(h, data.identity.marks)?);
        }
        out[field::SOURCE_LEVEL] = defined(level);
        out[field::FINAL_ATTACK_VALUE] = V::num(data.final_attack);
        out[field::STANDARD_CALCULATION] = V::bool(standard);
        if standard && base != V::U {
            out[field::SKILL_MULTIPLIER_PERCENT] = V::num(base.number() * 100.);
        }
        if source_matches {
            out[field::SKILL_MULTIPLIER_SOURCE_KEY] = defined(calc.source_key);
        }
        out[field::CALCULATION_MULTIPLIER] = V::num(calculation_multiplier);
        out[field::DAMAGE_SCALE_MULTIPLIER] = V::num(data.scale);
        for i in 0..table::ZONES.len() {
            let side = field::SCALES + table::ZONES.len() + 2 * i;
            out[field::SCALES + i] = V::num(if fixed { 1. } else { mods.scales.zone(i) });
            out[side] = V::num(if fixed { 1. } else { mods.scales.attacker[i] });
            out[side + 1] = V::num(if fixed { 1. } else { mods.scales.defender[i] });
        }
        out[field::CAN_CRITICAL] = V::bool(data.can_crit);
        out[field::CRITICAL_RATE] = V::num(if data.can_crit { a.critical } else { 0. });
        out[field::CRITICAL_DAMAGE_INCREASE] = V::num(a.critical_damage);
        out[field::CRITICAL_EXPECTATION_MULTIPLIER] = V::num(data.result.expectation_multiplier);
        out[field::NON_CRITICAL_DAMAGE] = V::num(data.result.non_critical);
        out[field::CRITICAL_DAMAGE] = V::num(data.result.critical);
        out[field::EXPECTED_DAMAGE] = V::num(data.result.expected);
        out[field::ENEMY_DEFENSE] = V::num(d.defense);
        out[field::ENEMY_RESISTANCE_PERCENT] = V::num(if fixed { 0. } else { d.percent });
        out[field::ENEMY_BASE_RESISTANCE_PERCENT] = defined(d.base_percent);
        out[field::DAMAGE_TAKEN_MULTIPLIER] = V::num(if fixed { 1. } else { d.taken });
        out[field::WEAKNESS_DAMAGE_MULTIPLIER] = V::num(if fixed { 1. } else { a.weakness });
        out[field::SHELTER_DAMAGE_MULTIPLIER] = V::num(if fixed { 0. } else { d.shelter });
        out[field::DIRECT_DAMAGE_MULTIPLIER] = V::num(direct);
        if data.level_factor {
            out[field::LEVEL_COEFFICIENT] = V::num(damage.ignite * damage.physical);
        }
        out[field::RESISTANCE_PERCENT_MULTIPLIER] = V::num(if fixed || self.kind == k::TRUE {
            1.
        } else {
            (1. - d.percent / 100.).max(0.)
        });
        Ok((h.record(table::FULL_DAMAGE, &out), multiplier))
    }

    fn settle(&self, mods: &mut Modifiers, mut sample: Sample) -> R {
        let h = self.h;
        mods.direct_attributes(self)?;
        mods.apply(self, k::BEFORE_CALCULATION, &mut sample)?;
        let (attack, mut detail) = if self.snapshot == V::U {
            (sample.attacker.attack, sample.attacker.detail)
        } else {
            (
                read::attack(h, self.snapshot)?.number(),
                AttackDetail::load(h, read::attack_detail(h, self.snapshot)?)?,
            )
        };
        let level = sample.attacker.level;
        let calc = calculate(
            h,
            self.params,
            self.operation,
            self.snapshot,
            BaseSource::Standard(mods, &sample),
        )?;
        mods.value = calc.base * mods.value;
        mods.inject(self, &sample)?;
        if !raw(self.kind) {
            mods.apply(self, k::AFTER_CALCULATION, &mut sample)?;
        }
        let data = self.resolve(mods, &sample)?;
        let ports = self.ports;
        let can_die = self
            .receiver
            .lifecycle(h, self.target, read::automatic_death)?;
        let applied = mods.publish(self)?;
        if detail.is_none() {
            detail = AttackDetail::load(h, read::attack_detail(h, ports)?)?;
        }
        let (detail, multiplier) =
            self.detail(mods, &sample, &calc, &data, attack, detail, level)?;
        health::Hit {
            ports,
            source: self.source,
            kind: self.kind,
            tags: self.tags,
            gameplay: self.gameplay_tags,
            part: self.part,
            transfer: self.transfer,
            skill: self.skill_info,
            cast: self.cast,
            can_die,
            identity: data.identity,
            result: data.result.result,
            triggers: data.result.triggers_critical,
            multiplier,
            modifiers: applied,
            detail,
        }
        .settle(h, health::Destination::Standard(self.receiver))?;
        if !h.truth(read::stagger_before_damage(h, self.params)?) {
            poise::execute(
                h,
                self.owner,
                self.receiver,
                self.step,
                self.operation,
                maybe(h, self.transfer, read::poise_ratio)?,
            )?;
        }
        Ok(V::T)
    }
}

pub(super) fn apply_hit(
    h: &Heap,
    owner: V,
    receiver: Receiver,
    step: V,
    operation: V,
    transfer: V,
    snapshot: V,
) -> R {
    let params = read::parameters(h, step)?;
    let stagger = read::kind(h, step)? == k::DEAL_STAGGER;
    if stagger || h.truth(read::stagger_before_damage(h, params)?) {
        poise::execute(
            h,
            owner,
            receiver,
            step,
            operation,
            maybe(h, transfer, read::poise_ratio)?,
        )?;
        if stagger {
            return Ok(V::T);
        }
    }
    let ports = h.fixed(owner, executor::DEPENDENCIES);
    let source = read::source_operator_id(h, ports)?;
    let target = receiver.target;
    let info = or(
        maybe(h, operation, read::skill_cast_info)?,
        read::skill_cast_info(h, ports)?,
    );
    let (cast, skill_type) = if info == V::U {
        (read::cast_id(h, ports)?, read::skill_type(h, ports)?)
    } else {
        (
            read::origin_cast_id(h, info)?,
            read::origin_skill_type(h, info)?,
        )
    };
    let kind = read::damage_type(h, params)?;
    let tags = tags_or_empty(h, read::tags(h, params)?);
    let gameplay_tags = tags_or_empty(h, read::gameplay_tags(h, params)?);
    let mut part = port::resolve_operation_part_transfer_info(h, &[operation])?;
    if transfer != V::U {
        part = port::copy_enemy_part_transfer_info(
            h,
            &[
                part,
                read::main_body_id(h, transfer)?,
                read::part_id(h, transfer)?,
            ],
        )?;
    }
    let skill_execution = maybe(h, operation, read::skill_execution)?;
    if skill_execution != V::U {
        write::has_output_damage_battle(h, skill_execution, V::T)?;
    }
    events::emit_deferred(
        h,
        receiver.env,
        &[(source, k::BEFORE_CALCULATE_DAMAGE)],
        false,
        || {
            Ok(h.record(
                table::BEFORE_DAMAGE,
                &[source, part, kind, tags, gameplay_tags],
            ))
        },
    )?;
    let sources = Sources::bind(h, receiver)?;
    let plan = Plan::new(h, params, tags)?;
    let sample = Sample::capture(h, sources, &plan)?;
    let packet = Packet {
        h,
        owner,
        ports,
        receiver,
        step,
        params,
        operation,
        transfer,
        snapshot,
        source,
        target,
        kind,
        tags,
        gameplay_tags,
        part,
        skill_info: or(info, V::NULL),
        skill_cast_id: or(maybe(h, info, read::skill_cast_id)?, V::NULL),
        cast,
        skill_type,
        buff: maybe(h, operation, read::executing_buff)?,
        sources,
        plan,
    };
    let mut mods = Modifiers::new();
    let result = packet.settle(&mut mods, sample);
    mods.dispose(&packet)?;
    result
}

// 生命流失按实体直接取属性，不进入普通伤害的修正链；身份、事件和生命消费与普通命中共用。
pub(super) fn life_drain(h: &Heap, owner: V, step: V, operation: V) -> R {
    let ports = h.fixed(owner, executor::DEPENDENCIES);
    let drain = read::life_drain(h, ports)?;
    if drain == V::U || operation == V::U {
        return Err(h.error("life-drain damage requires entity and action context ports"));
    }
    let params = read::parameters(h, step)?;
    if !h.truth(port::supports_life_drain_calculation(h, &[params])?) {
        return Err(h.error("unsupported life-drain calculation or processors"));
    }
    let source = executor::attacker_id(h, owner, &[step, operation])?;
    let query = port::explicit_damage_query(h, &[step])?;
    let query = if query.is_nullish() {
        h.object(&[(k::KIND, k::FIXED), (k::TARGET, k::ENEMY)])
    } else {
        query
    };
    let targets = executor::query_targets(h, owner, &[query, operation])?;
    let info = or(
        read::skill_cast_info(h, operation)?,
        read::skill_cast_info(h, ports)?,
    );
    let cast = if info == V::U {
        read::cast_id(h, ports)?
    } else {
        read::origin_cast_id(h, info)?
    };
    let receiver = Receiver::load(h, ports)?;
    before_action(h, receiver.env, ports, step, operation, source)?;
    let mut succeeded = false;
    let mut cursor = h.local_iter(targets)?;
    while let Some(selected) = h.local_next(&mut cursor)? {
        let target = port::runtime_target_entity_id(h, &[selected])?;
        if target == V::U
            || receiver.lifecycle(h, target, read::alive)? == V::F
            || optional(h, ports, read::target_exists(h, ports)?, &[selected])? == V::F
        {
            continue;
        }
        let vitals = h
            .bind_callback(read::resolve_vitals(h, drain)?, drain)
            .invoke(h, &[target])?;
        events::emit_deferred(
            h,
            receiver.env,
            &[(source, k::BEFORE_CALCULATE_DAMAGE)],
            false,
            || {
                Ok(h.record(
                    table::BEFORE_DAMAGE,
                    &[
                        source,
                        port::resolve_operation_part_transfer_info(h, &[operation])?,
                        k::LIFE_DRAIN,
                        tags_or_empty(h, read::tags(h, params)?),
                        tags_or_empty(h, read::gameplay_tags(h, params)?),
                    ],
                ))
            },
        )?;
        let tags = tags_or_empty(h, read::tags(h, params)?);
        let gameplay = tags_or_empty(h, read::gameplay_tags(h, params)?);
        let calc = calculate(
            h,
            params,
            operation,
            V::U,
            BaseSource::Drain {
                ports: drain,
                source,
                target,
            },
        )?;
        let result = rules::Attack::raw(calc.base)
            .calculate(None)
            .map_err(|e| range(h, e))?;
        let execution = read::skill_execution(h, operation)?;
        if execution != V::U {
            write::has_output_damage_battle(h, execution, V::T)?;
        }
        let identity =
            health::Identity::resolve(h, ports, step, operation, source, target, cast, tags)?;
        let can_die = receiver.lifecycle(h, target, read::automatic_death)?;
        let base = V::num(calc.base);
        let value = V::num(result.value);
        let mut detail = h.record(
            table::DRAIN,
            &[
                read::source_action_id(h, ports)?,
                base,
                base,
                value,
                value,
                value,
                V::F,
            ],
        );
        let buff = read::executing_buff(h, operation)?;
        if buff != V::U {
            let origin = h.spread(h.object(&[]), buff)?;
            detail = h.spread(origin, detail)?;
        }
        if h.truth(identity.marks) {
            h.spread(detail, identity.marks)?;
            h.define(detail, k::HIT_CRITICAL_OVERRIDE, V::NULL);
        }
        health::Hit {
            ports,
            source,
            kind: k::LIFE_DRAIN,
            tags,
            gameplay,
            part: V::U,
            transfer: V::U,
            skill: or(info, V::NULL),
            cast,
            can_die,
            identity,
            result,
            triggers: false,
            multiplier: V::U,
            modifiers: V::U,
            detail,
        }
        .settle(
            h,
            health::Destination::Drain {
                env: receiver.env,
                target,
                vitals,
                ports: drain,
            },
        )?;
        succeeded = true;
    }
    Ok(V::bool(read::always_next(h, params)? != V::F || succeeded))
}
