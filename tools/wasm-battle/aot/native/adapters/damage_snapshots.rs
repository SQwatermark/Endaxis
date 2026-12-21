//! 对应 staticPlayerDamageSnapshots、resolveOperatorAttack 与 attackReceiptDetail。
//! 本次命中的元素和标签在采样前已经确定，只读取本次公式会消费的乘区和抗性。
//! 失衡加成始终采样，是否计入乘区仍在计算前处理器执行完毕后判断。
use super::*;
use port::{combat_attribute_set as set, combat_buff_container as buffs};
use table::field;

#[derive(Clone, Copy)]
pub(super) struct Sources {
    pub attacker: V,
    pub defender: V,
    pub attack_attributes: V,
    pub defense_attributes: V,
    panel: V,
    program: V,
    can_critical: bool,
    base: V,
}

impl Sources {
    pub fn bind(h: &Heap, receiver: Receiver) -> Result<Self, V> {
        let input = receiver.attacker;
        let attacker = read::buffs(h, input)?;
        let defender = receiver.defender;
        let panel = read::panel(h, input)?;
        let program = read::program(h, input)?;
        if panel == V::U {
            let id = read::operator_id(h, or(program, input))?;
            return Err(h.error(&format!(
                "operator '{}' has no resolved panel",
                h.string(id)
            )));
        }
        Ok(Self {
            attacker,
            defender,
            attack_attributes: h.fixed(attacker, buffs::ATTRIBUTES),
            defense_attributes: h.fixed(defender, buffs::ATTRIBUTES),
            panel,
            program,
            can_critical: read::can_critical(h, input)? != V::F,
            base: maybe(
                h,
                maybe(h, receiver.enemy, read::program)?,
                read::defender_attributes,
            )?,
        })
    }

    pub fn revisions(self, h: &Heap) -> [V; 2] {
        [
            h.fixed(self.attack_attributes, set::REVISION),
            h.fixed(self.defense_attributes, set::REVISION),
        ]
    }

    pub fn container(self, side: V) -> V {
        if side == k::ATTACKER {
            self.attacker
        } else {
            self.defender
        }
    }
}

const STATS: usize = table::STATS.len();
const SCALES: usize = table::SCALE_KEYS.len();

#[derive(Clone, Copy)]
pub(super) struct AttackDetail {
    panel_attack: V,
    main: V,
    secondary: V,
    operator: V,
    weapon: V,
    percent: V,
    flat: V,
    attributes: [V; STATS],
    coefficients: [V; STATS],
    raw: V,
    armed: V,
    actual: V,
    min: V,
    max: V,
    totals: Option<[V; table::SLOTS.len()]>,
}

fn resolve_attack(h: &Heap, panel: V, attrs: V) -> Result<(f64, Option<AttackDetail>), V> {
    let mut attributes = [V::U; STATS];
    let mut coefficients = [V::U; STATS];
    let mut scalar = 1.;
    for (i, stat) in table::STATS.into_iter().enumerate() {
        let value = attrs::get(h, attrs, stat, V::U)?.number().floor();
        let coefficient = attrs::get(h, attrs, table::factor(stat), V::U)?;
        attributes[i] = V::num(value);
        coefficients[i] = coefficient;
        scalar += value * coefficient.number();
    }
    let has_atk = attrs::has(h, attrs, k::ATK)? == V::T;
    let fallback = read::attack_before_attribute_scalar(h, panel)?;
    let base = if has_atk {
        attrs::get(h, attrs, k::ATK, V::U)?
    } else {
        fallback
    };
    let value = base.number() * scalar;
    let detail = read::attack_detail(h, panel)?;
    if detail == V::U {
        return Ok((value, None));
    }
    let totals = attrs::modifier_slot_values(h, attrs, k::ATK)?;
    let state = h.fixed(attrs, set::STATE);
    let definition = h.map_value(read::definitions(h, state)?, k::ATK);
    Ok((
        value,
        Some(AttackDetail {
            panel_attack: V::num(value),
            main: read::main_attribute(h, panel)?,
            secondary: read::secondary_attribute(h, panel)?,
            operator: read::operator_base_attack(h, detail)?,
            weapon: read::weapon_base_attack(h, detail)?,
            percent: totals[table::BASE_MULTIPLIER],
            flat: totals[table::BASE_FINAL_ADDITION],
            attributes,
            coefficients,
            raw: or(h.map_value(read::raw_values(h, state)?, k::ATK), fallback),
            armed: attrs::get_armed(h, attrs, k::ATK, V::U)?,
            actual: if has_atk { base } else { V::num(0.) },
            min: maybe(h, definition, read::minimum)?,
            max: maybe(h, definition, read::maximum)?,
            totals: Some(totals),
        }),
    ))
}

impl AttackDetail {
    fn save(self, h: &Heap) -> V {
        let base = h.record(
            table::RUNTIME_BASE,
            &[
                self.raw,
                self.armed,
                self.actual,
                self.min,
                self.max,
                self.totals
                    .map_or(V::U, |slots| h.record(table::SLOTS_LAYOUT, &slots)),
            ],
        );
        h.record(
            table::ATTACK_DETAIL,
            &[
                self.operator,
                self.weapon,
                self.percent,
                self.flat,
                self.panel_attack,
                self.main,
                self.secondary,
                h.record(table::STATS_LAYOUT, &self.attributes),
                h.record(table::STATS_LAYOUT, &self.coefficients),
                base,
            ],
        )
    }

    pub fn load(h: &Heap, value: V) -> Result<Option<Self>, V> {
        if value == V::U {
            return Ok(None);
        }
        let attrs = read::attributes(h, value)?;
        let coeffs = read::coefficients(h, value)?;
        let mut attributes = [V::U; STATS];
        let mut coefficients = [V::U; STATS];
        for (i, stat) in table::STATS.into_iter().enumerate() {
            attributes[i] = h.get(attrs, stat)?;
            coefficients[i] = h.get(coeffs, stat)?;
        }
        let base = read::runtime_base(h, value)?;
        let slots = maybe(h, base, read::modifiers)?;
        let totals = if slots == V::U {
            None
        } else {
            let mut values = [V::U; table::SLOTS.len()];
            for (i, slot) in table::SLOTS.into_iter().enumerate() {
                values[i] = h.get(slots, slot)?;
            }
            Some(values)
        };
        Ok(Some(Self {
            panel_attack: read::panel_attack(h, value)?,
            main: read::main_attribute(h, value)?,
            secondary: read::secondary_attribute(h, value)?,
            operator: read::operator_base_attack(h, value)?,
            weapon: read::weapon_base_attack(h, value)?,
            percent: read::attack_percent(h, value)?,
            flat: read::flat_attack(h, value)?,
            attributes,
            coefficients,
            raw: maybe(h, base, read::raw)?,
            armed: maybe(h, base, read::armed)?,
            actual: maybe(h, base, read::value)?,
            min: maybe(h, base, read::minimum)?,
            max: maybe(h, base, read::maximum)?,
            totals,
        }))
    }

    pub fn freeze(self, attack: f64, out: &mut [V; table::COUNT]) {
        if (self.panel_attack.number() - attack).abs() > f64::EPSILON {
            return;
        }
        if let Some(totals) = self.totals {
            out[field::ATTACK_DETAIL_RAW_BASE] = self.raw;
            out[field::ATTACK_DETAIL_ARMED_BASE] = self.armed;
            out[field::ATTACK_DETAIL_ACTUAL_BASE] = self.actual;
            out[field::ATTACK_DETAIL_MINIMUM] = defined(self.min);
            out[field::ATTACK_DETAIL_MAXIMUM] = defined(self.max);
            out[field::SLOTS..field::SLOTS + totals.len()].copy_from_slice(&totals);
        }
        out[field::ATTACK_DETAIL_OPERATOR_BASE] = self.operator;
        out[field::ATTACK_DETAIL_WEAPON_BASE] = self.weapon;
        out[field::ATTACK_DETAIL_ATTACK_PERCENT] = self.percent;
        out[field::ATTACK_DETAIL_FLAT_ATTACK] = self.flat;
        out[field::ATTACK_DETAIL_MAIN_ATTRIBUTE] = self.main;
        out[field::ATTACK_DETAIL_SECONDARY_ATTRIBUTE] = self.secondary;
        for i in 0..STATS {
            out[field::ATTACK_DETAIL_STRENGTH + i] = self.attributes[i];
            out[field::ATTACK_DETAIL_STRENGTH_COEFFICIENT + i] = self.coefficients[i];
        }
    }
}

pub(super) fn attack_keys(
    detail: Option<AttackDetail>,
    mut consume: impl FnMut(V) -> Result<(), V>,
) -> Result<(), V> {
    consume(k::ATK)?;
    if let Some(d) = detail {
        for (i, stat) in table::STATS.into_iter().enumerate() {
            if d.coefficients[i].number() != 0. {
                consume(stat)?;
            }
            if d.attributes[i].number().floor() != 0. {
                consume(table::factor(stat))?;
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(super) struct ScaleField {
    pub side: V,
    pub zone: V,
    pub key: V,
    pub index: usize,
}

fn scale_index(h: &Heap, key: V) -> Result<usize, V> {
    table::scale_index(key).ok_or_else(|| h.error("unknown damage scale attribute"))
}
fn includes(h: &Heap, filter: V, v: V) -> bool {
    filter == v || (h.collection_name(filter) == "Array" && list(h, filter).any(|x| x == v))
}

pub(super) struct Plan {
    params: V,
    kind: V,
    resistance: V,
    taken: V,
    fields: [ScaleField; SCALES],
    len: usize,
}
impl Plan {
    pub fn new(h: &Heap, params: V, tags: V) -> Result<Self, V> {
        let kind = read::damage_type(h, params)?;
        let [resistance, taken] = table::resistance_attributes(kind);
        let mut fields = [ScaleField {
            side: V::U,
            zone: V::U,
            key: V::U,
            index: 0,
        }; SCALES];
        let mut len = 0;
        let mut add = |side: V, zone: V, key: V| -> Result<(), V> {
            fields[len] = ScaleField {
                side,
                zone,
                key,
                index: scale_index(h, key)?,
            };
            len += 1;
            Ok(())
        };
        let [increase, enhanced, vulnerability] = table::typed_attributes(kind);
        if increase != V::U {
            add(k::ATTACKER, k::NORMAL, increase)?;
        }
        for tag in classifications(h, tags) {
            let skill = table::skill_attribute(tag);
            let extra = table::abnormal_attribute(tag);
            if skill != V::U {
                add(k::ATTACKER, k::NORMAL, skill)?;
            }
            if extra != V::U {
                add(k::ATTACKER, k::ABNORMAL_AND_BURST, extra)?;
            }
        }
        add(
            k::ATTACKER,
            k::NORMAL,
            k::DAMAGE_TO_STAGGERED_ENEMY_INCREASE,
        )?;
        if increase != V::U {
            add(k::ATTACKER, k::ENHANCED, enhanced)?;
            add(k::DEFENDER, k::VULNERABLE, vulnerability)?;
        }
        Ok(Self {
            params,
            kind,
            resistance,
            taken,
            fields,
            len,
        })
    }
    pub fn fields(&self) -> &[ScaleField] {
        &self.fields[..self.len]
    }

    fn calculation(&self, h: &Heap, side: V, attributes: V) -> R {
        if read::calculation(h, self.params)? != k::ATTRIBUTE
            || (read::attribute_source(h, self.params)? == k::TARGET) != (side == k::DEFENDER)
        {
            return Ok(V::U);
        }
        let key = read::calculation_attribute(h, self.params)?;
        if key == V::U || attrs::has(h, attributes, key)? != V::T {
            return Err(h.error(&format!(
                "damage calculation attribute '{}' is not available on the {}",
                if key.is_nullish() {
                    String::new()
                } else {
                    h.string(key)
                },
                h.string(side)
            )));
        }
        attrs::get(h, attributes, key, V::U)
    }
}

// 采样时只冻结来源和槽值。结算确实引用这一属性时才展开回执，避免为无关属性分配对象。
#[derive(Clone, Copy)]
enum Origin {
    Equipment(V, V),
    Skill(V, V),
    Buff(V),
}
#[derive(Clone, Copy)]
pub(super) struct Detail {
    pub key: V,
    origin: Origin,
    slot: V,
    value: V,
}
impl Detail {
    pub fn is_effective(self) -> bool {
        self.value.number() != table::slot_identity(self.slot).number()
    }

    pub fn materialize(self, h: &Heap, side: V) -> R {
        let Self {
            key,
            origin,
            slot,
            value,
        } = self;
        Ok(match origin {
            Origin::Equipment(source, id) => h.record(
                table::PANEL_MODIFIER,
                &[k::ATTRIBUTE, source, id, side, key, slot, value],
            ),
            Origin::Skill(id, skill) => h.record(
                table::SKILL_MODIFIER,
                &[k::ATTRIBUTE, id, skill, side, key, slot, value],
            ),
            Origin::Buff(state) => attrs::project_modifier(h, side, state, key, slot, value)?,
        })
    }
}
fn append_buffs(h: &Heap, container: V, details: &mut Vec<Detail>) -> Result<(), V> {
    attrs::visit_active_modifiers(h, container, |state, key, slot, value| {
        details.push(Detail {
            key,
            origin: Origin::Buff(state),
            slot,
            value,
        });
        Ok(())
    })
}

pub(super) struct Attacker {
    pub details: Vec<Detail>,
    pub scales: [f64; SCALES],
    pub attack: f64,
    pub detail: Option<AttackDetail>,
    pub calculation: V,
    pub critical: f64,
    pub critical_damage: f64,
    pub level: V,
    pub weakness: f64,
    pub ignite: f64,
    pub physical: f64,
}
pub(super) struct Defender {
    pub details: Vec<Detail>,
    pub scales: [f64; SCALES],
    pub calculation: V,
    pub defense: f64,
    pub shelter: f64,
    pub breaking: f64,
    pub resistance: V,
    pub percent: f64,
    pub base_percent: V,
    pub taken: f64,
}
pub(super) struct Sample {
    pub attacker: Attacker,
    pub defender: Defender,
    revisions: [V; 2],
}

fn panel_modifiers(
    h: &Heap,
    plan: &Plan,
    source: Sources,
    details: &mut Vec<Detail>,
) -> Result<[f64; SCALES], V> {
    let panel = source.panel;
    let program = source.program;
    let id = read::operator_id(h, panel)?;
    let mut result = [0.; SCALES];
    for item in list(h, read::receipt(h, panel)?) {
        let source = read::source(h, item)?;
        if read::kind(h, source)? != k::EQUIPMENT || read::stat(h, item)? != k::ATTACK {
            continue;
        }
        let value = read::value(h, item)?;
        if value.number() == 0. {
            continue;
        }
        let slot = match read::operation(h, item)? {
            k::PERCENT => k::BASE_MULTIPLIER,
            k::FLAT => k::BASE_FINAL_ADDITION,
            _ => continue,
        };
        details.push(Detail {
            key: k::ATK,
            origin: Origin::Equipment(source, id),
            slot,
            value,
        });
    }
    for modifier in list(h, read::combat_modifiers(h, panel)?) {
        let kind = read::kind(h, modifier)?;
        let (key, slot) = match kind {
            k::STATIC_DAMAGE_INCREASE => (
                table::static_increase(read::target(h, modifier)?),
                k::ADDITION,
            ),
            k::DAMAGE_SCALE => {
                let key = table::equipment_scale(read::target(h, modifier)?);
                if key == V::U {
                    continue;
                }
                (key, read::slot(h, modifier)?)
            }
            k::DAMAGE_BONUS => {
                if !includes(h, read::damage_types(h, modifier)?, plan.kind) {
                    continue;
                }
                let skills = read::skill_types(h, modifier)?;
                if skills != V::U
                    && (program == V::U || !includes(h, skills, read::skill_type(h, program)?))
                {
                    continue;
                }
                let key = table::damage_increase(plan.kind);
                if key == V::U {
                    return Err(h.error(&format!(
                        "static damage bonus for '{}' has no recovered damage-scale attribute",
                        h.string(plan.kind)
                    )));
                }
                (key, k::ADDITION)
            }
            _ => continue,
        };
        let value = read::value(h, modifier)?;
        if kind != k::DAMAGE_SCALE {
            result[scale_index(h, key)?] += value.number();
        }
        let origin = read::source(h, modifier)?;
        if origin != V::U && value != V::U && value.number() != 0. {
            details.push(Detail {
                key,
                origin: Origin::Equipment(origin, id),
                slot,
                value,
            });
        }
    }
    Ok(result)
}

impl Sample {
    pub fn capture(h: &Heap, src: Sources, plan: &Plan) -> Result<Self, V> {
        let revisions = src.revisions(h);
        let mut details = Vec::new();
        let mut scales = panel_modifiers(h, plan, src, &mut details)?;
        let stat_modifiers = maybe(h, src.program, read::stat_modifiers)?;
        let critical_rate = maybe(h, stat_modifiers, read::critical_rate)?;
        let stagger = maybe(h, stat_modifiers, read::damage_to_staggered_enemy_increase)?;
        let attributes = src.attack_attributes;
        for field in plan.fields() {
            if field.side != k::ATTACKER {
                continue;
            }
            scales[field.index] += attrs::get(h, attributes, field.key, V::U)?.number();
            if field.key == k::DAMAGE_TO_STAGGERED_ENEMY_INCREASE {
                scales[field.index] += fallback_number(stagger, 0.);
            }
        }
        let (attack, detail) = resolve_attack(h, src.panel, attributes)?;
        for (key, value, slot) in [
            (k::CRITICAL_RATE, critical_rate, k::BASE_ADDITION),
            (k::DAMAGE_TO_STAGGERED_ENEMY_INCREASE, stagger, k::ADDITION),
        ] {
            if value != V::U && value.number() != 0. {
                details.push(Detail {
                    key,
                    origin: Origin::Skill(
                        read::operator_id(h, src.program)?,
                        read::skill_id(h, src.program)?,
                    ),
                    slot,
                    value,
                });
            }
        }
        append_buffs(h, src.attacker, &mut details)?;
        let calculation = plan.calculation(h, k::ATTACKER, attributes)?;
        let critical = if critical_rate == V::U {
            attrs::get(h, attributes, k::CRITICAL_RATE, V::U)?
        } else {
            let modifier = attrs::attribute_modifier_values(h, k::BASE_ADDITION, critical_rate)?;
            attrs::get_with_additional_modifiers(
                h,
                attributes,
                k::CRITICAL_RATE,
                h.array(vec![modifier]),
            )?
        };
        let get = |key| attrs::get(h, attributes, key, V::U).map(V::number);
        let attacker = Attacker {
            details,
            scales,
            attack,
            detail,
            calculation,
            critical: if src.can_critical {
                critical.number()
            } else {
                0.
            },
            critical_damage: get(k::CRITICAL_DAMAGE_INCREASE)?,
            level: read::level(h, src.panel)?,
            weakness: get(k::WEAKNESS_DAMAGE_MULTIPLIER)?,
            ignite: get(k::IGNITE_DAMAGE_SCALAR)?,
            physical: get(k::PHYSICAL_INFLICTION_DAMAGE_SCALAR)?,
        };
        let attributes = src.defense_attributes;
        let get = |key| attrs::get(h, attributes, key, V::U).map(V::number);
        let base_percent = if plan.resistance != V::U && !src.base.is_nullish() {
            read::percent(h, h.get(read::resistances(h, src.base)?, plan.kind)?)?
        } else {
            V::U
        };
        let calculation = plan.calculation(h, k::DEFENDER, attributes)?;
        let mut scales = [0.; SCALES];
        for field in plan.fields() {
            if field.side == k::DEFENDER {
                scales[field.index] = get(field.key)?;
            }
        }
        let (percent, taken) = if plan.resistance != V::U {
            (get(plan.resistance)?, get(plan.taken)?)
        } else {
            (0., 1.)
        };
        let base_defense = maybe(h, src.base, read::defense)?;
        let mut details = Vec::new();
        append_buffs(h, src.defender, &mut details)?;
        let defender = Defender {
            details,
            scales,
            calculation,
            base_percent,
            defense: if base_defense.is_nullish() {
                get(k::DEF)?
            } else {
                base_defense.number()
            },
            shelter: get(k::SHELTER_DAMAGE_MULTIPLIER)?,
            breaking: fallback_number(
                maybe(h, src.base, read::breaking_attack_damage_taken_multiplier)?,
                1.,
            ),
            resistance: plan.resistance,
            percent,
            taken,
        };
        Ok(Self {
            attacker,
            defender,
            revisions,
        })
    }

    pub fn refresh(
        &mut self,
        h: &Heap,
        src: Sources,
        plan: &Plan,
        frozen: [bool; 2],
    ) -> Result<(), V> {
        if self.revisions == src.revisions(h) {
            return Ok(());
        }
        let next = Self::capture(h, src, plan)?;
        self.revisions = next.revisions;
        if !frozen[0] {
            self.attacker = next.attacker;
        }
        if !frozen[1] {
            self.defender = next.defender;
        }
        Ok(())
    }
}

pub(crate) fn prepare(h: &Heap, owner: V, step: V, context: V, data: V) -> R {
    let params = read::parameters(h, step)?;
    if read::kind(h, step)? != k::DEAL_DAMAGE || read::take_attack_snapshot(h, params)? != V::T {
        return Ok(V::U);
    }
    let attacker = executor::attacker_executor(h, owner, &[step, context])?;
    if attacker != owner {
        return prepare(h, attacker, step, context, data);
    }
    let state = port::require_operation_state(h, &[data, k::DEAL_DAMAGE])?;
    if read::snapshot(h, state)? != V::U {
        return Ok(V::U);
    }
    if !matches!(read::calculation(h, params)?, V::U | k::STANDARD) {
        return Err(h.error("attack snapshot currently requires standard attack-scale damage"));
    }
    let scale = hits::attack_scale(h, params, context)?;
    let sources = Sources::bind(
        h,
        Receiver::load(h, h.fixed(owner, executor::DEPENDENCIES))?,
    )?;
    let tags = read::tags(h, params)?;
    let plan = Plan::new(h, params, tags)?;
    let sampled = Sample::capture(h, sources, &plan)?.attacker;
    let mut keys = [V::U; 1 + 2 * STATS];
    let mut used = 0;
    attack_keys(sampled.detail, |k| {
        keys[used] = k;
        used += 1;
        Ok(())
    })?;
    let mut selected = Vec::new();
    for detail in sampled.details {
        if keys[..used].contains(&detail.key) {
            selected.push(detail.materialize(h, k::ATTACKER)?);
        }
    }
    let modifiers = h.clone_graph(h.array(selected))?;
    let attack_scale = scale.scale;
    let calculation = scale.calculation;
    let snapshot = h.record(
        table::PREPARED,
        &[
            modifiers,
            V::num(sampled.attack),
            sampled.detail.map_or(V::HOLE, |d| d.save(h)),
            attack_scale,
            defined(scale.source_key),
            scale.factor,
            if calculation == V::U {
                V::HOLE
            } else {
                port::limit_value_calculation(h, &[calculation])?
            },
            V::num(sampled.attack * attack_scale.number()),
        ],
    );
    write::snapshot(h, state, snapshot)?;
    Ok(V::U)
}
