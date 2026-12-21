use super::*;
struct AttackPanel {
    attack: f64,
    detail: Option<[f64; 14]>,
    sources: Vec<(usize, usize, f64)>,
}
pub struct AttackSnapshot {
    panel: AttackPanel,
    scale: Cell,
}

#[derive(Clone, Copy)]
struct Scale([[f64; 7]; 2]);
impl Scale {
    fn apply(&mut self, side: usize, zone: usize, value: f64) {
        let v = &mut self.0[side - 1][zone - 1];
        if zone == Zone::product {
            *v *= 1. + value
        } else {
            *v += value
        }
    }
    fn total(&self) -> f64 {
        (0..7).fold(1., |result, i| {
            result * (self.0[0][i] * self.0[1][i]).max(0.)
        })
    }
}
impl Engine<'_> {
    pub fn category(&self, cast: usize) -> usize {
        if cast == 0 {
            return 0;
        }
        self.p.skills[self.p.inputs[cast - 1].skill - 1].category
    }
    // 条件复用动作序列。将伤害上下文限制在这次调用内，避免用 Buff 的创建者冒充本次攻击对象。
    fn apply_modifiers(&mut self, c: Context, hit: usize, who: usize, scale: &mut Scale) -> Result {
        for (side, host) in [(Side::attacker, c.source), (Side::defender, who)] {
            let mut i = 0;
            while i < self.w.buffs.len() {
                let b = &self.w.buffs[i];
                i += 1;
                if b.owner != host || !b.enabled || b.dead || !b.registered {
                    continue;
                }
                let d = &self.p.effects[b.def - 1];
                if d.damage.is_empty() {
                    continue;
                }
                let id = b.id;
                for m in d.damage.iter().filter(|m| m.side == side) {
                    let Some(buff) = self
                        .w
                        .buffs
                        .iter()
                        .find(|b| b.id == id && !b.dead && b.enabled)
                    else {
                        break;
                    };
                    let ctx = Context {
                        owner: host,
                        input: who,
                        producer: id as i32,
                        skill: 0,
                        ..buff.ctx
                    };
                    let payload = Payload {
                        source: c.source,
                        cast: c.cast,
                        hit,
                        element: self.p.hits[hit - 1].element,
                        category: self.category(c.cast),
                        target: who,
                        ..Payload::default()
                    };
                    let mut scope = Scope {
                        payload,
                        board: buff.scope.board.clone(),
                        ..Scope::default()
                    };
                    let affixed = buff.affix != 0;
                    let applied = self.execute(ctx, &mut scope, m.condition)?;
                    if m.condition != 0 {
                        let Some(buff) = self.w.buffs.iter_mut().find(|b| b.id == id && !b.dead)
                        else {
                            break;
                        };
                        buff.scope.board = scope.board.clone();
                    }
                    if !applied {
                        continue;
                    }
                    for proc in &m.processors {
                        let part = scope.board.read(proc.addition);
                        scale.apply(proc.side, proc.zone, part);
                        if part != 0. {
                            emit!(
                                self,
                                Adjustment,
                                id,
                                proc.side,
                                proc.zone,
                                part,
                                (proc.zone == Zone::combo && affixed) as u8
                            )
                        }
                    }
                }
            }
        }
        Ok(())
    }
    fn attack(&self, owner: usize, mods: &[usize]) -> Result<AttackPanel> {
        let mut sources = Vec::new();
        let actor = &self.p.actors[owner - 1];
        let (mut raw, mut percent, mut flat, mut add) = (actor.base, actor.percent, actor.flat, 0.);
        let mut factors = [0.; 4];
        let (mut base, mut per, mut extra, mut final_stats) = ([0.; 4], [0.; 4], [0.; 4], [0.; 4]);
        let mut updated = false;
        for &index in mods {
            let b = &self.w.buffs[index];
            for (j, m) in self.p.effects[b.def - 1].modifiers.iter().enumerate() {
                let factor = actor.stats.iter().position(|s| s.factor == m.attribute);
                let attr = actor.stats.iter().position(|s| s.id == m.attribute);
                if attr.is_none() && factor.is_none() && m.attribute != actor.attack_key {
                    continue;
                }
                updated = true;
                for _ in 0..b.layers {
                    let v = b.mods[j];
                    if let Some(i) = factor {
                        factors[i] += v
                    } else if let Some(i) = attr {
                        match m.slot {
                            Slot::BaseMultiplier => per[i] += v,
                            Slot::BaseAddition => base[i] += v,
                            Slot::Addition => extra[i] += v,
                            _ => return Err(Fault::Unsupported("attribute slots")),
                        }
                    } else {
                        match m.slot {
                            Slot::BaseMultiplier => percent += v,
                            Slot::BaseAddition => raw += v,
                            Slot::BaseFinalAddition => flat += v,
                            Slot::Addition => add += v,
                            _ => return Err(Fault::Unsupported("attack slots")),
                        }
                    }
                    if v != 0. {
                        sources.push((b.id, j, v))
                    }
                }
            }
        }
        let armed = (raw.clamp(0., 1e6) * (1. + percent).max(0.) + flat).clamp(0., 1e6);
        let actual = (armed + add).clamp(0., 1e6);
        let mut scalar = 1.;
        for (i, stat) in actor.stats.iter().enumerate() {
            factors[i] += stat.coefficient;
            final_stats[i] = (((stat.value + base[i]) * (1. + per[i])).clamp(0., 100000.)
                + extra[i])
                .clamp(0., 100000.)
                .floor();
            scalar += final_stats[i] * factors[i]
        }
        let attack = actual * scalar;
        let detail = updated.then_some([
            raw - actor.base,
            percent,
            flat,
            add,
            armed,
            actual,
            factors[0],
            factors[1],
            factors[2],
            factors[3],
            final_stats[0],
            final_stats[1],
            final_stats[2],
            final_stats[3],
        ]);
        Ok(AttackPanel {
            attack,
            detail,
            sources,
        })
    }
    fn scale_operand(&self, c: Context, board: &Board, v: Value) -> Cell {
        match v {
            Value::Number { value } => Cell {
                number: value,
                ..Cell::default()
            },
            Value::Variable {
                key,
                fallback,
                negate,
            } => {
                let mut cell = self.w.lookup(c, board, key).unwrap_or(Cell {
                    number: fallback,
                    ..Cell::default()
                });
                if negate {
                    cell.number = -cell.number
                }
                cell
            }
        }
    }
    // 快照仅固定攻击面板、来源与技能倍率，伤害加成和目标抗性仍取命中时刻。
    pub fn take_snapshot(&self, c: Context, board: &Board, hit: usize) -> Result<AttackSnapshot> {
        if c.source == 0 || c.source > self.p.actors.len() {
            return Err(Fault::Unsupported("snapshot source"));
        }
        let panel = self.attack(c.source, &self.w.active_modifiers(c.source))?;
        let scale = self.scale_operand(c, board, self.p.hits[hit - 1].scale);
        Ok(AttackSnapshot { panel, scale })
    }
    fn adjusted(&mut self, mods: &[usize], key: usize, side: usize, base: f64) -> f64 {
        let mut value = base;
        for &i in mods {
            let b = &self.w.buffs[i];
            for (j, m) in self.p.effects[b.def - 1].modifiers.iter().enumerate() {
                if m.attribute != key {
                    continue;
                }
                let part = b.mods[j];
                for _ in 0..b.layers {
                    value += part;
                    if part != 0. {
                        emit!(self, Modifier, b.id, j, part, side, 0)
                    }
                }
            }
        }
        value
    }
    pub fn hit(&mut self, c: Context, scope: &Scope, hit: usize, who: usize) -> Result {
        let c = if self.p.hits[hit - 1].owner {
            Context {
                source: c.owner,
                ..c
            }
        } else {
            c
        };
        if who != ENEMY || c.source == 0 || c.source > self.p.actors.len() {
            return Err(Fault::Unsupported("damage route"));
        }
        let action = &self.p.hits[hit - 1];
        let a = &self.p.actors[c.source - 1];
        let snapshot = if action.snapshot {
            Some(
                scope
                    .snapshots
                    .iter()
                    .find(|(h, _)| *h == hit)
                    .ok_or(Fault::Unsupported("missing attack snapshot"))?
                    .1
                    .as_ref(),
            )
        } else {
            None
        };
        let cell = snapshot.map_or_else(
            || self.scale_operand(c, &scope.board, action.scale),
            |s| s.scale.clone(),
        );
        let payload = Payload {
            source: c.source,
            cast: c.cast,
            hit,
            element: action.element,
            category: self.category(c.cast),
            target: who,
            ..Payload::default()
        };
        let poise = self.w.read(c, &scope.board, action.poise);
        let stagger = poise > 0. && (!action.controlled_poise || self.w.main == c.source);
        if action.before_poise && stagger {
            self.apply_poise(c, poise, poise * a.poise_factor)?
        }
        emit!(self, BeginHit);
        let offense = self.w.active_modifiers(c.source);
        let defense = self.w.active_modifiers(who);
        let current = self.attack(c.source, &offense)?;
        let panel = snapshot.map_or(&current, |s| &s.panel);
        for &(id, index, value) in &panel.sources {
            emit!(self, Modifier, id, index, value, Side::attacker, 0)
        }
        let atk = panel.attack;
        if let Some(d) = &panel.detail {
            emit!(
                self, Panel, atk, d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7], d[8], d[9],
                d[10], d[11], d[12], d[13]
            )
        }
        let mut scale = Scale([[1.; 7]; 2]);
        for inject in &action.attributes {
            if inject.broken && self.w.recovery <= 0. {
                continue;
            }
            if inject.sources > 0 {
                emit!(self, ScaleSources, hit, inject.sources)
            }
            let active = if inject.side == Side::attacker {
                &offense
            } else {
                &defense
            };
            let mut amount = inject.value;
            for &index in active {
                let buff = &self.w.buffs[index];
                let def = &self.p.effects[buff.def - 1];
                for (j, m) in def.modifiers.iter().enumerate() {
                    if m.attribute != inject.attribute {
                        continue;
                    }
                    if m.slot == Slot::FinalMultiplier {
                        return Err(Fault::Unsupported("damage modifier product"));
                    }
                    let part = buff.mods[j];
                    for _ in 0..buff.layers {
                        amount += part;
                        if part != 0. {
                            emit!(self, Modifier, buff.id, j, part, inject.side, inject.zone)
                        }
                    }
                }
            }
            scale.apply(inject.side, inject.zone, amount);
        }
        self.apply_modifiers(c, hit, who, &mut scale)?;
        let multiplier = scale.total();
        let raw = match action.base {
            DamageBase::Standard => atk * cell.number,
            // 处决在进入公共伤害公式前，分别舍入目标修正后的攻击和技能倍率。
            DamageBase::Breaking { taken, multiplier } => {
                ((cell.number as f32 * multiplier as f32) * (atk * taken) as f32) as f64
            }
        };
        let attack = raw * multiplier;
        let mut chance = self.adjusted(&offense, self.p.chance_key, Side::attacker, a.chance);
        let mut increase = self.adjusted(&offense, self.p.critical_key, Side::attacker, a.critical);
        for m in &action.instant {
            let part = self.w.read(c, &scope.board, m.value);
            let value = if m.attribute == self.p.chance_key {
                &mut chance
            } else {
                &mut increase
            };
            let product = m.slot == Slot::FinalMultiplier;
            if product {
                *value *= part
            } else {
                *value += part
            }
            if part != if product { 1. } else { 0. } {
                emit!(
                    self,
                    Instant,
                    c.owner,
                    c.cast,
                    m.attribute,
                    part,
                    c.producer,
                    product as u8
                )
            }
        }
        let shelter = self.adjusted(&defense, self.p.shelter_key, Side::defender, action.shelter);
        let percent = self.adjusted(
            &defense,
            action.resistance_key,
            Side::defender,
            action.resistance_percent,
        );
        let resist = ((1. - percent / 100.) * action.taken).max(0.);
        let rolled = action.can_critical
            && chance > EPS
            && chance + EPS >= if self.p.sampled { self.w.random() } else { 0. };
        let factor = if rolled { 1. + increase } else { 1. };
        let critical = rolled && self.p.sampled;
        let average = if action.can_critical {
            1. + chance.clamp(0., 1.) * increase
        } else {
            1.
        };
        let level = if action.ignite {
            a.ignite
        } else if action.physical {
            a.physical
        } else {
            1.
        };
        let formula = |crit: f64| attack * crit * action.defense * (1. - shelter) * resist * level;
        let amount = formula(factor);
        let normal = if factor == 0. {
            formula(1.)
        } else {
            amount / factor
        };
        let damage = if self.p.sampled {
            amount
        } else {
            normal * average
        };
        // 结算前通知可以触发新一笔命中，但不能改变已经算完的本次面板。
        if action.finisher && self.w.finisher != 0 {
            let id = std::mem::take(&mut self.w.finisher);
            self.finish(id, Reason::other)?;
        }
        self.dispatch(who, Signal::beforeTakeDamage, payload)?;
        self.dispatch(c.source, Signal::beforeOutputDamage, payload)?;
        let old = self.w.hp;
        self.w.hp = (self.w.hp - damage).max(0.);
        let remaining = self.w.hp;
        self.w.damage += damage;
        self.w.hits += 1;
        let [attacker, defender] = scale.0;
        self.describe(&cell.calculation)?;
        let parts = cell
            .calculation
            .factor()
            .filter(|_| action.physical || action.burst);
        emit!(
            self,
            Strike,
            c.source,
            c.cast,
            c.producer,
            hit,
            cell.number,
            parts.is_some() as u8,
            parts.map_or(cell.number, |v| v.base),
            parts.map_or(1., |v| v.extra),
            parts.map_or(1., |v| v.multiplier),
            raw,
            multiplier,
            attack,
            critical as u8,
            if self.p.sampled { factor } else { average },
            normal,
            normal * (1. + increase),
            normal * average,
            damage,
            old - self.w.hp,
            self.w.hp,
            action.defense,
            resist,
            level,
            scope.burst,
            parts.and_then(|v| v.intensity).unwrap_or(-1.),
            attacker[0],
            attacker[1],
            attacker[2],
            attacker[3],
            attacker[4],
            attacker[5],
            attacker[6],
            defender[0],
            defender[1],
            defender[2],
            defender[3],
            defender[4],
            defender[5],
            defender[6],
            c.origin,
            chance,
            increase,
            average,
            percent,
            shelter,
            current.attack
        );
        if critical || action.can_critical && !self.p.sampled {
            self.dispatch(c.source, Signal::outputCriticalDamage, payload)?
        }
        self.dispatch(who, Signal::takeDamage, payload)?;
        self.dispatch(c.source, Signal::outputDamage, payload)?;
        if !action.before_poise && stagger {
            self.apply_poise(c, poise, poise * a.poise_factor)?;
        }
        if action.buff_damage {
            emit!(
                self,
                BuffHit,
                c.source,
                c.producer,
                hit,
                cell.number,
                damage,
                old - remaining,
                remaining
            )
        }
        Ok(())
    }
}
