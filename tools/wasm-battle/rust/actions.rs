use super::*;

pub fn compare(lhs: f64, op: Compare, rhs: f64) -> bool {
    compare_typed(lhs as f32, op, rhs as f32, EPS as f32)
}
fn compare_typed<T: Copy + PartialOrd + std::ops::Add<Output = T> + std::ops::Sub<Output = T>>(
    l: T,
    op: Compare,
    r: T,
    e: T,
) -> bool {
    let difference = if l >= r { l - r } else { r - l };
    match op {
        Compare::Less => l < r - e,
        Compare::LessOrEqual => l <= r + e,
        Compare::Greater => l > r + e,
        Compare::GreaterOrEqual => l >= r - e,
        Compare::Equal => difference <= e,
        Compare::NotEqual => difference > e,
    }
}
pub fn matches(tags: &[usize], mode: Match, has: impl Fn(usize) -> bool) -> bool {
    let yes = if matches!(mode, Match::HasAll | Match::ExceptAll) {
        tags.iter().copied().all(has)
    } else {
        tags.iter().copied().any(has)
    };
    if matches!(mode, Match::ExceptAny | Match::ExceptAll) {
        !yes
    } else {
        yes
    }
}

impl Engine<'_> {
    // 动态写入只区分本层和直接实体层。数值相等时保留原精度，计算来源可独立更新。
    fn write(&mut self, c: Context, scope: &mut Board, key: usize, cell: Cell) {
        self.write_value(c, scope, key, cell.number, |_| cell.calculation)
    }
    fn write_value(
        &mut self,
        c: Context,
        scope: &mut Board,
        key: usize,
        mut number: f64,
        describe: impl FnOnce(f64) -> Calculation,
    ) {
        let mut board = &mut *scope;
        if self.p.entity_keys.contains(&key) && c.owner != ENEMY {
            if c.owner <= self.p.actors.len() {
                board = &mut self.w.members[c.owner - 1].board
            } else if let Some(o) = self.w.objects.iter_mut().find(|o| o.id == c.owner) {
                board = &mut o.board
            }
        }
        if let Some(previous) = board.lookup(key) {
            if (previous.number - number).abs() <= EPS {
                number = previous.number
            }
        }
        board.assign(
            key,
            Cell {
                number,
                calculation: describe(number),
            },
        );
        self.refresh(c, scope)
    }
    pub fn targets(&self, c: Context, s: &Scope, t: &Target) -> Vec<usize> {
        let single = match t {
            Target::Empty => return Vec::new(),
            Target::Controlled => {
                if self.w.main == 0 {
                    return Vec::new();
                } else {
                    self.w.main
                }
            }
            Target::Party => return (1..=self.p.actors.len()).collect(),
            Target::ImmediateSource { of } => {
                let Some(id) = self
                    .targets(c, s, &of[0])
                    .into_iter()
                    .find(|&id| !is_point(id))
                else {
                    return Vec::new();
                };
                self.w.object(id).map_or(id, |o| o.ctx.source)
            }
            Target::Limit { base, max } => {
                let mut targets = self.targets(c, s, &base[0]);
                targets.truncate(*max);
                return targets;
            }
            Target::Owner => c.owner,
            Target::Source => c.source,
            Target::Input => c.input,
            Target::Enemy => ENEMY,
            Target::Except { include, exclude } => {
                let mut list = self.targets(c, s, &include[0]);
                let exclude = self.targets(c, s, &exclude[0]);
                list.retain(|id| !exclude.contains(id));
                return list;
            }
            Target::Filtered { base, tags, mode } => {
                let mut list = self.targets(c, s, &base[0]);
                list.retain(|&id| matches(tags, *mode, |tag| self.tagged(id, tag)));
                return list;
            }
            Target::EnemyTagged { mode, tags } => {
                if matches(tags, *mode, |tag| self.tagged(ENEMY, tag)) {
                    ENEMY
                } else {
                    return vec![];
                }
            }
            Target::Team {
                exclude_owner,
                source,
            } => {
                return (1..=self.p.actors.len())
                    .rev()
                    .filter(|&id| !exclude_owner || id != if *source { c.source } else { c.owner })
                    .collect()
            }
            Target::Owned {
                same,
                source,
                filters,
            } => {
                return self
                    .w
                    .objects
                    .iter()
                    .filter(|o| {
                        o.def > 0
                            && o.ctx.source == if *source { c.source } else { c.owner }
                            && (!*same || o.ctx.cast == c.cast)
                            && filters
                                .iter()
                                .all(|f| matches(&f.tags, f.mode, |tag| self.tagged(o.id, tag)))
                    })
                    .map(|o| o.id)
                    .collect()
            }
            Target::Group { key } => {
                return s
                    .groups
                    .iter()
                    .find(|p| p.0 == *key)
                    .map(|(_, ids)| {
                        ids.iter()
                            .copied()
                            .filter(|&id| self.w.exists(id))
                            .collect()
                    })
                    .unwrap_or_default()
            }
        };
        if self.w.exists(single) {
            vec![single]
        } else {
            vec![]
        }
    }
    pub fn test(
        &mut self,
        c: Context,
        s: &mut Scope,
        pc: usize,
        index: usize,
        check: &Check,
    ) -> Result<bool> {
        let ok = match *check {
            Check::Role {
                ref target,
                weapon,
                ref items,
            } => self
                .targets(c, s, target)
                .into_iter()
                .find(|&who| who > 0 && who <= self.p.actors.len())
                .is_some_and(|who| {
                    let a = &self.p.actors[who - 1];
                    items.contains(&if weapon { a.weapon } else { a.role })
                }),
            Check::Attribute {
                ref target,
                op,
                ref left,
                ref right,
            } => {
                if let Some(who) = self
                    .targets(c, s, target)
                    .into_iter()
                    .find(|&who| who > 0 && who <= self.p.actors.len())
                {
                    let read = |x: &Deck| match *x {
                        Deck::Attribute { id } => self.p.actors[who - 1]
                            .stats
                            .iter()
                            .find(|v| v.id == id)
                            .map(|v| v.deck)
                            .ok_or(Fault::Unsupported("deck attribute")),
                        Deck::Operand { value } => {
                            Ok(self.w.read(c, &s.board, value) as f32 as f64)
                        }
                    };
                    compare_typed(read(left)?, op, read(right)?, EPS as f32 as f64)
                } else {
                    false
                }
            }
            Check::ObjectKind {
                ref target,
                actor,
                enemy,
                entity,
            } => self.targets(c, s, target).iter().any(|&id| {
                if id == ENEMY {
                    enemy
                } else if id <= self.p.actors.len() {
                    actor
                } else {
                    entity
                }
            }),
            Check::Same {
                ref first,
                ref second,
            } => self.targets(c, s, first) == self.targets(c, s, second),
            Check::Layers { op, value } => {
                let b = self
                    .w
                    .buffs
                    .iter()
                    .find(|v| v.id == c.producer as usize)
                    .ok_or(Fault::Unsupported("missing layer source"))?;
                compare(b.layers as f64, op, self.w.read(c, &s.board, value))
            }
            Check::Constant { value } => value,
            Check::PhysicalType { ref types } => types.contains(&s.payload.physical),
            Check::Consumed { op, value, save } => {
                let quantity = s.payload.layers as f64;
                let ok = quantity > 0. && compare(quantity, op, self.w.read(c, &s.board, value));
                if ok && save != 0 {
                    self.write(
                        c,
                        &mut s.board,
                        save,
                        Cell {
                            number: quantity,
                            ..Cell::default()
                        },
                    )
                }
                ok
            }
            Check::Hit => c.skill != 0 && s.hit,
            Check::Staggered { ref target } => {
                self.targets(c, s, target).first() == Some(&ENEMY) && self.w.recovery > 0.
            }
            Check::Poise {
                ref target,
                op,
                value,
                missing,
            } => {
                match self
                    .targets(c, s, target)
                    .into_iter()
                    .find(|&id| !is_point(id))
                {
                    None => compare(0., op, self.w.read(c, &s.board, value)),
                    Some(ENEMY) if self.p.poise > 0. => {
                        compare(self.w.poise, op, self.w.read(c, &s.board, value))
                    }
                    _ => missing,
                }
            }
            Check::Health {
                ref target,
                ratio,
                op,
                value,
            } => {
                let list = self.targets(c, s, target);
                if list.iter().any(|&x| x != ENEMY) {
                    return Err(Fault::Unsupported("actor health query"));
                }
                !list.is_empty()
                    && compare(
                        if ratio {
                            self.w.hp / self.p.hp
                        } else {
                            self.w.hp
                        },
                        op,
                        self.w.read(c, &s.board, value),
                    )
            }
            Check::SameCast => {
                s.payload.cast != 0
                    && self
                        .w
                        .buffs
                        .iter()
                        .any(|b| b.id == c.producer as usize && b.affix == s.payload.cast)
            }
            Check::Armor {
                ref target,
                op,
                value,
            } => {
                self.targets(c, s, target).contains(&ENEMY)
                    && compare(self.p.armor, op, self.w.read(c, &s.board, value))
            }
            Check::Rank {
                ref target,
                ref ranks,
            } => self.targets(c, s, target).contains(&ENEMY) && ranks.contains(&self.p.rank),
            Check::Range {
                ref source,
                ref target,
                within,
            } => {
                within
                    && !self.targets(c, s, source).is_empty()
                    && !self.targets(c, s, target).is_empty()
            }
            Check::Marker {
                ref target,
                key,
                absent,
                cooldown,
            } => self.targets(c, s, target).first().is_some_and(|owner| {
                self.w
                    .markers
                    .iter()
                    .any(|m| m.cooldown == cooldown && m.key == key && m.owner == *owner)
                    != absent
            }),
            Check::Main { ref target } => self.targets(c, s, target).contains(&self.w.main),
            Check::Count {
                ref target,
                op,
                value,
            } => compare(self.targets(c, s, target).len() as f64, op, value),
            Check::Tagged {
                ref target,
                mode,
                ref tags,
            } => self
                .targets(c, s, target)
                .iter()
                .any(|&id| matches(tags, mode, |x| self.tagged(id, x))),
            Check::Compare { left, op, right } => compare(
                self.w.read(c, &s.board, left),
                op,
                self.w.read(c, &s.board, right),
            ),
            // 复合条件的动作会自行产生检查回执，外层本身不再登记一次。
            Check::Action { entry } => return self.execute(c, s, entry),
            Check::SkillId { ref ids } => ids.contains(&s.payload.skill_id),
            Check::SkillType { ref types, origin } => types.contains(&if origin {
                self.category(s.payload.cast)
            } else {
                s.payload.category
            }),
            Check::SpGain {
                ref sources,
                ref methods,
            } => {
                s.payload.sp_type != 0
                    && (sources.is_empty() || sources.contains(&s.payload.sp_type))
                    && (methods.is_empty() || methods.contains(&s.payload.sp_method))
            }
            Check::Element { ref elements } => elements.contains(&s.payload.element),
            Check::EventBuff { ref ids } => {
                s.payload.effect > 0 && ids.contains(&self.p.effects[s.payload.effect - 1].id)
            }
            Check::EventTags { ref tags, mode } => {
                s.payload.effect > 0
                    && matches(tags, mode, |x| {
                        self.p.effects[s.payload.effect - 1].tags.contains(&x)
                    })
            }
            Check::HasBuff {
                ref target,
                ref effects,
                ref tags,
                mode,
                same,
                distinct,
                missing,
                op,
                value,
            } => {
                let first = self.targets(c, s, target).first().copied();
                if first.is_none() && !missing {
                    false
                } else {
                    if same && c.cast == 0 {
                        return Err(Fault::Unsupported("same-cast buff query outside a skill"));
                    }
                    let mut ids = Vec::new();
                    let mut n = 0;
                    for b in &self.w.buffs {
                        if !b.registered
                            || b.dead
                            || Some(b.owner) != first
                            || same && c.cast != b.ctx.cast
                        {
                            continue;
                        }
                        let def = &self.p.effects[b.def - 1];
                        if !(if tags.is_empty() {
                            effects.contains(&def.id)
                        } else {
                            matches(tags, mode, |t| def.tags.contains(&t))
                        }) {
                            continue;
                        }
                        if distinct {
                            if !ids.contains(&def.id) {
                                ids.push(def.id);
                                n += 1
                            }
                        } else {
                            n += b.layers
                        }
                    }
                    compare(n as f64, op, self.w.read(c, &s.board, value))
                }
            }
            Check::DamageTags { ref tags, mode } => {
                s.payload.hit > 0
                    && matches(tags, mode, |t| {
                        self.p.hits[s.payload.hit - 1].tags.contains(&t)
                    })
            }
            Check::Unsupported { error } => return Err(Fault::Rule(error)),
        };
        if c.skill > 0 {
            emit!(self, Test, c.owner, c.cast, c.skill, pc, ok as u8, index)
        }
        Ok(ok)
    }
    pub fn execute(&mut self, c: Context, s: &mut Scope, pc: usize) -> Result<bool> {
        if pc == 0 {
            return Ok(true);
        }
        if self.depth >= 80 {
            return Err(Fault::Unsupported("recursive graph"));
        }
        self.depth += 1;
        let result = self.sequence(c, s, pc);
        self.depth -= 1;
        result
    }
    fn sequence(&mut self, c: Context, s: &mut Scope, mut pc: usize) -> Result<bool> {
        let mut remaining = self.p.code.len();
        let mut invert = false;
        while pc > 0 {
            if remaining == 0 {
                return Err(Fault::Unsupported("cyclic sequence"));
            }
            remaining -= 1;
            #[cfg(battle_coverage)]
            VISITS.with_borrow_mut(|v| v[pc - 1] += 1);
            let node = &self.p.code[pc - 1];
            if c.skill > 0
                && !matches!(
                    node.op,
                    Op::WatchTags { .. }
                        | Op::Any { .. }
                        | Op::Branch { .. }
                        | Op::Switch { .. }
                        | Op::Invert
                        | Op::Jump { .. }
                        | Op::Test { .. }
                        | Op::Each { .. }
                        | Op::Channel { .. }
                        | Op::Once { .. }
                        | Op::Aura { .. }
                        | Op::Apply { aura: true, .. }
                        | Op::Launch { .. }
                )
            {
                emit!(self, Step, c.owner, c.cast, c.skill, pc);
            }
            if invert && !matches!(node.op, Op::Test { .. } | Op::Any { .. } | Op::Fail { .. }) {
                return Err(Fault::Unsupported("invert non-condition"));
            }
            match node.op {
                Op::AddTags {
                    ref target,
                    ref paths,
                } => {
                    let selected = self.targets(c, s, target);
                    if !self.attach_tags(s, pc, paths, selected)? {
                        return Ok(false);
                    }
                }
                Op::WatchTags {
                    ref query,
                    when,
                    body,
                } => self.observe_tags(c, s, pc, query, when, body)?,
                Op::Invert => invert = true,
                Op::Switch {
                    key,
                    ref choices,
                    fallback,
                    always,
                } => {
                    let choice = self.w.read(c, &s.board, key);
                    let next = choices
                        .iter()
                        .find(|row| {
                            compare(choice, Compare::Equal, self.w.read(c, &s.board, row.value))
                        })
                        .map_or(fallback, |row| row.entry);
                    if !self.execute(c, s, next)? && !always {
                        return Ok(false);
                    }
                }
                Op::CountBuff {
                    ref target,
                    ref ids,
                    key,
                    ref tags,
                    mode,
                } => {
                    let owners = self.targets(c, s, target);
                    let total = self
                        .w
                        .buffs
                        .iter()
                        .filter(|v| {
                            v.registered
                                && !v.dead
                                && owners.contains(&v.owner)
                                && (if !ids.is_empty() {
                                    ids.contains(&self.p.effects[v.def - 1].id)
                                } else {
                                    matches(tags, mode, |tag| {
                                        self.p.effects[v.def - 1].tags.contains(&tag)
                                    })
                                })
                        })
                        .map(|v| v.layers)
                        .sum::<usize>();
                    self.write(
                        c,
                        &mut s.board,
                        key,
                        Cell {
                            number: total as f64,
                            ..Cell::default()
                        },
                    )
                }
                Op::ReadBuff {
                    ref target,
                    mode,
                    ref tags,
                    ref ids,
                    read,
                    key,
                } => {
                    let Some(to) = self.targets(c, s, target).first().copied() else {
                        return Ok(false);
                    };
                    let Some(b) = self.w.buffs.iter().find(|b| {
                        b.owner == to
                            && b.registered
                            && !b.dead
                            && (if !ids.is_empty() {
                                ids.contains(&self.p.effects[b.def - 1].id)
                            } else {
                                matches(tags, mode, |tag| {
                                    self.p.effects[b.def - 1].tags.contains(&tag)
                                })
                            })
                    }) else {
                        return Ok(false);
                    };
                    let cell = b
                        .scope
                        .board
                        .lookup(read)
                        .ok_or(Fault::Unsupported("missing buff value"))?;
                    self.write(c, &mut s.board, key, cell)
                }
                Op::Physical {
                    multiplier,
                    multiplier_key,
                    ignore_key,
                    ref target,
                    ref source,
                    type_id,
                    knock_down,
                    no_guard,
                    reaction,
                    skip,
                    force,
                } => {
                    let Some(from) = self.targets(c, s, source).first().copied() else {
                        return Ok(false);
                    };
                    if !skip {
                        for to in self.targets(c, s, target) {
                            if to != ENEMY {
                                return Err(Fault::Unsupported("physical recipient"));
                            }
                            let active = force
                                || self.w.buffs.iter().any(|b| {
                                    b.owner == to
                                        && b.registered
                                        && !b.dead
                                        && self.p.effects[b.def - 1].id
                                            == self.p.effects[no_guard - 1].id
                                });
                            let signal = Payload {
                                physical: type_id,
                                source: from,
                                cast: c.cast,
                                target: to,
                                ..Payload::default()
                            };
                            if active {
                                self.dispatch(
                                    from,
                                    Signal::beforeOutputPhysicalInfliction,
                                    signal,
                                )?;
                                self.dispatch(to, Signal::beforeTakePhysicalInfliction, signal)?;
                            }
                            let def = if active { reaction } else { no_guard };
                            let mut board = Board::defaults(&self.p.effects[def - 1].initial, 0);
                            if active && multiplier_key != 0 {
                                let factor = self.w.read(c, &s.board, multiplier);
                                if (factor - 1.).abs() > EPS {
                                    board.assign(
                                        multiplier_key,
                                        Cell {
                                            number: factor,
                                            ..Cell::default()
                                        },
                                    )
                                }
                                if ignore_key != 0 {
                                    board.assign(
                                        ignore_key,
                                        Cell {
                                            number: 1.,
                                            ..Cell::default()
                                        },
                                    )
                                }
                            }
                            self.grant(
                                Context { source: from, ..c },
                                to,
                                def,
                                board,
                                GrantInfo {
                                    physical: type_id,
                                    ..GrantInfo::default()
                                },
                            )?;
                            if active {
                                if knock_down {
                                    self.dispatch(from, Signal::beforeOutputKnockDown, signal)?
                                }
                                self.dispatch(from, Signal::afterOutputPhysicalInfliction, signal)?;
                                self.dispatch(to, Signal::afterTakePhysicalInfliction, signal)?;
                            }
                            if knock_down {
                                emit!(self, KnockDown, from, to, type_id, active as u8)
                            }
                        }
                    }
                }
                Op::GrantGlobal { .. } => self.add_party(pc, c, s)?,
                Op::FinishParent => {
                    let id = self
                        .w
                        .buffs
                        .iter()
                        .find(|b| b.id == c.producer as usize)
                        .map_or(0, |b| b.global);
                    if id == 0 {
                        return Ok(false);
                    }
                    self.end_party(id)?;
                }
                Op::Affix => {
                    if self.processing == 0 {
                        return Ok(false);
                    }
                    let buff = self
                        .w
                        .buffs
                        .iter_mut()
                        .find(|b| b.id == c.producer as usize)
                        .ok_or(Fault::Unsupported("missing affix owner"))?;
                    buff.affix = self.processing;
                    self.w.affixes.push(buff.id);
                }
                Op::Mark {
                    ref target,
                    key,
                    duration,
                    global,
                    cooldown,
                } => {
                    for owner in self.targets(c, s, target) {
                        let remaining = self.w.read(c, &s.board, duration);
                        if cooldown {
                            self.w.markers.retain(|item| {
                                !item.cooldown || item.key != key || item.owner != owner
                            })
                        }
                        self.w.markers.push(Marker {
                            owner,
                            key,
                            remaining,
                            global,
                            cooldown,
                        })
                    }
                }
                Op::ReadSp { requested, actual } => {
                    if s.payload.sp_type == 0 {
                        return Err(Fault::Unsupported("sp gain outside event"));
                    }
                    if requested != 0 {
                        self.write(
                            c,
                            &mut s.board,
                            requested,
                            Cell {
                                number: s.payload.requested,
                                ..Cell::default()
                            },
                        )
                    }
                    if actual != 0 {
                        self.write(
                            c,
                            &mut s.board,
                            actual,
                            Cell {
                                number: s.payload.actual,
                                ..Cell::default()
                            },
                        )
                    }
                }
                Op::EnergyGain {
                    ref target,
                    value,
                    coef,
                } => {
                    let base = self.w.read(c, &s.board, value) * self.w.read(c, &s.board, coef);
                    for id in self.targets(c, s, target) {
                        if id == 0 || id > self.p.actors.len() {
                            return Err(Fault::Unsupported("energy recipient"));
                        }
                        self.add_energy(c, id, base, false)
                    }
                }
                Op::Ignite {
                    ref target,
                    ref source,
                    signal,
                    key,
                } => {
                    let Some(from) = self.targets(c, s, source).first().copied() else {
                        return Ok(false);
                    };
                    let mut successful = Vec::new();
                    for to in self.targets(c, s, target) {
                        if self.ignite(c, from, to, signal)? {
                            successful.push(to)
                        }
                    }
                    if key != 0 {
                        s.group(key, successful)
                    }
                }
                Op::Fail { error } => return Err(Fault::Rule(error)),
                Op::End => break,
                Op::Presentation => {
                    s.hidden.push(s.interval);
                    self.w.presentation = true;
                    emit!(self, Presentation, c.source, c.cast, 1);
                }
                Op::Once { key, body } => {
                    if s.once.contains(&pc) {
                        if key != 0 {
                            return Ok(false);
                        }
                    } else {
                        s.once.push(pc);
                        let input = if key == 0 {
                            c.input
                        } else {
                            self.targets(c, s, &Target::Group { key })
                                .first()
                                .copied()
                                .unwrap_or(NONE)
                        };
                        let passed = self.execute(Context { input, ..c }, s, body)?;
                        if key != 0 && !passed {
                            return Ok(false);
                        }
                    }
                }
                Op::Channel { .. } => {
                    let mut channel = Channel {
                        interval: s.interval,
                        input: c.input,
                        pc,
                        frame: None,
                        elapsed: 0.,
                        scans: 0,
                        targets: Vec::new(),
                    };
                    self.tick_channel(c, s, &mut channel, 0.)?;
                    if s.interval != 0 {
                        s.channels.push(channel)
                    }
                }
                Op::Each { ref target, body }
                | Op::Aura {
                    ref target,
                    on_enter: body,
                } => {
                    for input in self.targets(c, s, target) {
                        self.execute(Context { input, ..c }, s, body)?;
                    }
                }
                Op::Any { ref conditions } => {
                    let mut passed = false;
                    for (i, condition) in conditions.iter().enumerate() {
                        if self.test(c, s, pc, i, condition)? {
                            passed = true;
                            break;
                        }
                    }
                    if passed == invert {
                        return Ok(false);
                    }
                    invert = false
                }
                Op::Test { ref condition } => {
                    if self.test(c, s, pc, 0, condition)? == invert {
                        return Ok(false);
                    }
                    invert = false
                }
                Op::Branch {
                    ref condition,
                    yes,
                    no,
                    always,
                } => {
                    let entry = if self.test(c, s, pc, 0, condition)? {
                        yes
                    } else {
                        no
                    };
                    if !self.execute(c, s, entry)? && !always {
                        return Ok(false);
                    }
                }
                Op::Pull {
                    ref targets,
                    ref destination,
                    enemy,
                    always,
                } => {
                    let ok = !self.targets(c, s, destination).is_empty()
                        && self.targets(c, s, targets).iter().any(|&id| {
                            if enemy {
                                id == ENEMY
                            } else {
                                id != 0 && id <= self.p.actors.len()
                            }
                        });
                    if !ok && !always {
                        return Ok(false);
                    }
                }
                Op::Merge { key, ref sources } => {
                    let mut out = vec![];
                    for group in sources {
                        for item in self.targets(c, s, group) {
                            if !out.contains(&item) {
                                out.push(item)
                            }
                        }
                    }
                    s.group(key, out)
                }
                Op::Points {
                    key,
                    count,
                    ref origin,
                } => {
                    let origins = self.targets(c, s, origin);
                    let n = self.w.read(c, &s.board, count).ceil().max(0.) as usize;
                    if origins.len() > 1 || n > 65535 {
                        return Err(Fault::Unsupported("point count or origin"));
                    }
                    let count = if origins.is_empty() { 0 } else { n };
                    let out = (0..count).map(|_| self.w.point()).collect();
                    s.group(key, out)
                }
                Op::Find { ref target, key } | Op::Copy { ref target, key } => {
                    s.group(key, self.targets(c, s, target))
                }
                Op::EntityTarget { key } => {
                    let target = self.w.object(c.owner).map_or(NONE, |o| o.ctx.input);
                    s.group(
                        key,
                        if self.w.exists(target) {
                            vec![target]
                        } else {
                            Vec::new()
                        },
                    );
                }
                Op::Write {
                    key,
                    op,
                    left,
                    right,
                    calculate,
                } => {
                    let a = self.w.read(c, &s.board, left) as f32;
                    let b = self.w.read(c, &s.board, right) as f32;
                    let number = match op {
                        MathOp::Assign => b,
                        MathOp::Multiply => a * b,
                        MathOp::Divide => a / b,
                        MathOp::Add => a + b,
                        MathOp::Subtract => a - b,
                    } as f64;
                    if !number.is_finite() {
                        return Err(Fault::Unsupported("non-finite blackboard value"));
                    }
                    let rhs = self.w.calculation(c, &s.board, right);
                    if matches!(op, MathOp::Assign) && !calculate {
                        self.write(
                            c,
                            &mut s.board,
                            key,
                            Cell {
                                number,
                                calculation: rhs,
                            },
                        );
                    } else {
                        let lhs = self.w.calculation(c, &s.board, left);
                        self.write_value(c, &mut s.board, key, number, |stored| {
                            Calculation::operation(pc, op, a as f64, b as f64, stored, lhs, rhs)
                        });
                    }
                }
                Op::Attribute {
                    catalog,
                    key,
                    attr,
                    ref target,
                    base,
                    divisor,
                    multiplier,
                    floor,
                    armed,
                } => {
                    let id = self
                        .targets(c, s, target)
                        .first()
                        .copied()
                        .ok_or(Fault::Unsupported("attribute target"))?;
                    if id == ENEMY || id > self.p.actors.len() {
                        return Err(Fault::Unsupported("attribute on non-operator"));
                    }
                    let stat = self.p.actors[id - 1]
                        .attributes
                        .iter()
                        .find(|p| p.key == attr)
                        .ok_or(Fault::Unsupported("missing operator attribute"))?;
                    let mut value = if armed { stat.armed } else { stat.base };
                    if catalog {
                        value += self.base_additions(id, attr)
                    } else if attr == self.p.arts_key || attr == self.p.energy_key {
                        value = (value + self.base_additions(id, attr)).max(0.)
                    }
                    if floor {
                        value = (value / self.w.read(c, &s.board, divisor)).floor()
                    }
                    let result = self.w.read(c, &s.board, base)
                        + value * self.w.read(c, &s.board, multiplier);
                    let number = if catalog {
                        result
                    } else {
                        result as f32 as f64
                    };
                    self.write(
                        c,
                        &mut s.board,
                        key,
                        Cell {
                            number,
                            ..Cell::default()
                        },
                    );
                }
                Op::AdjustCooldown { ref target, .. } => {
                    for owner in self.targets(c, s, target) {
                        self.adjust_cooldown(owner, c, s, pc)?
                    }
                }
                Op::Jump {
                    destination,
                    ref condition,
                } => {
                    if self.test(c, s, pc, 0, condition)? {
                        if s.jump.replace(destination).is_some() {
                            return Err(Fault::Unsupported("multiple timeline jumps"));
                        }
                    } else {
                        s.waiting.push((s.interval, pc, true))
                    }
                }
                Op::Refresh => self.refresh(c, &s.board),
                Op::Setting { ref items } => {
                    for item in items {
                        let intensity = self.intensity(c.source);
                        let Some((column, setting, arts, number)) =
                            item.value(self.w.read(c, &s.board, item.column), intensity, false)
                        else {
                            continue;
                        };
                        let calculation = Calculation::setting(
                            column,
                            setting,
                            arts,
                            item.has_enhance.then_some(intensity),
                            item.unit,
                        );
                        self.write(
                            c,
                            &mut s.board,
                            item.key,
                            Cell {
                                number,
                                calculation,
                            },
                        );
                    }
                }
                Op::Basic { skill } => s.mappings.push((s.interval, skill)),
                Op::Operable { ref skills } => s
                    .allowed
                    .extend(skills.iter().map(|&key| (s.interval, key))),
                Op::Launch { .. } => self.launch(c, pc, s)?,
                Op::SetRemaining { ref target, value } => {
                    if let Some(id) = self
                        .targets(c, s, target)
                        .into_iter()
                        .find(|id| !is_point(*id))
                    {
                        if let Some(life) = self
                            .w
                            .object(id)
                            .filter(|o| o.lifetime >= 0.)
                            .map(|o| o.lifetime)
                        {
                            let remaining = self.w.read(c, &s.board, value).clamp(0., life);
                            if let Some(o) = self.w.objects.iter_mut().find(|o| o.id == id) {
                                if (remaining - o.remaining).abs() > EPS {
                                    o.remaining = remaining
                                }
                            }
                        }
                    }
                }
                Op::Spawn {
                    ref target,
                    ref at,
                    point,
                    ref duration,
                    ..
                } => {
                    let ttl = duration
                        .first()
                        .map(|v| self.w.read(c, &s.board, *v).max(0.));
                    let who = self.targets(c, s, target).first().copied().unwrap_or(NONE);
                    let origins = self.targets(c, s, at);
                    if point {
                        if origins.iter().any(|&id| !is_point(id)) {
                            self.w.point();
                            self.spawn(c, pc, who, s, ttl)?
                        }
                    } else {
                        for _ in origins {
                            self.spawn(c, pc, who, s, ttl)?
                        }
                    }
                }
                Op::IgnoreGlobal {
                    ref target,
                    ignore,
                    revert,
                } => {
                    for id in self.targets(c, s, target) {
                        self.ignore_global(id, ignore);
                        if revert {
                            s.overrides.push((s.interval, id, !ignore))
                        }
                    }
                }
                Op::Interrupt { ref target } => {
                    if let Some(&id) = self.targets(c, s, target).first() {
                        if c.skill > 0 && id == c.owner {
                            s.interrupted = true
                        } else {
                            self.interrupt(id, 0, false)?
                        }
                    }
                }
                Op::Interruptible => s.interruptible = true,
                Op::FinishOwner { ref target } => {
                    for id in self.targets(c, s, target) {
                        if id <= self.p.actors.len() {
                            return Err(Fault::Unsupported("finish actor"));
                        }
                        if let Some(o) = self.w.objects.iter_mut().find(|o| o.id == id) {
                            if o.def == 0 {
                                return Err(Fault::Unsupported("explicit projectile finish"));
                            }
                            o.ending.get_or_insert(0.);
                        }
                    }
                }
                Op::Stagger {
                    ref target,
                    value,
                    controlled,
                } => {
                    let base = self.w.read(c, &s.board, value);
                    if base > 0. && (!controlled || self.w.main == c.source) {
                        for to in self.targets(c, s, target) {
                            if to != ENEMY {
                                return Err(Fault::Unsupported("stagger target"));
                            }
                            self.apply_poise(
                                c,
                                base,
                                base * self.p.actors[c.source - 1].poise_factor,
                            )?;
                        }
                    }
                }
                Op::Damage { hit, ref target } => {
                    for who in self.targets(c, s, target) {
                        s.hit = true;
                        self.hit(c, s, hit, who)?
                    }
                }
                Op::Clock {
                    curve,
                    link,
                    owner,
                    attacker,
                    include_target,
                    ref targets,
                } => {
                    let targets = targets
                        .iter()
                        .flat_map(|t| self.targets(c, s, t))
                        .collect::<Vec<_>>();
                    if self.p.curves[curve - 1].global {
                        self.start_clock(c, s, curve, NONE, targets, link)?
                    } else {
                        if attacker {
                            self.start_clock(
                                c,
                                s,
                                curve,
                                if owner { c.owner } else { c.source },
                                vec![],
                                link,
                            )?
                        }
                        if include_target {
                            for id in targets {
                                self.start_clock(c, s, curve, id, vec![], link)?
                            }
                        }
                    }
                }
                Op::PassiveUi { ref target, value } => {
                    if let Some(to) = self
                        .targets(c, s, target)
                        .into_iter()
                        .find(|&v| !is_point(v))
                    {
                        emit!(
                            self,
                            PassiveUi,
                            c.source,
                            to,
                            self.w.read(c, &s.board, value)
                        )
                    }
                }
                Op::Distance {
                    ref source,
                    ref target,
                    key,
                } => {
                    // 当前正式模拟只保留逻辑目标。两端均解析为实体时距离为零，解析失败不覆写。
                    if self
                        .targets(c, s, source)
                        .into_iter()
                        .any(|id| !is_point(id))
                        && self
                            .targets(c, s, target)
                            .into_iter()
                            .any(|id| !is_point(id))
                    {
                        self.write(c, &mut s.board, key, Cell::default())
                    }
                }
                Op::Apply {
                    aura: _,
                    successors: _,
                    count,
                    lifetime_cast,
                    ref target,
                    ref source,
                    ref grants,
                    linked,
                    child,
                    inherit,
                    icon,
                } => {
                    let guard = (pc, c.owner);
                    if self.active.contains(&guard) {
                        return Ok(false);
                    }
                    self.active.push(guard);
                    let sources = self.targets(c, s, source);
                    if sources.len() > 1 {
                        return Err(Fault::Unsupported("ambiguous buff source"));
                    }
                    if let Some(&from) = sources.first() {
                        let ctx = Context {
                            source: from,
                            cast: if inherit { c.cast } else { 0 },
                            ..c
                        };
                        let repetitions =
                            (self.w.read(c, &s.board, count) as f32).ceil().max(0.) as usize;
                        if repetitions > 65535 {
                            return Err(Fault::Unsupported("buff application count"));
                        }
                        for to in self.targets(c, s, target) {
                            if !self.w.exists(to) {
                                continue;
                            }
                            for _ in 0..repetitions {
                                for item in grants {
                                    let def = self.w.read(c, &s.board, item.effect) as usize;
                                    let mut data =
                                        Board::defaults(&self.p.effects[def - 1].initial, 0);
                                    for pair in &item.assign {
                                        let copied = match pair.value {
                                            Value::Variable {
                                                key, negate: false, ..
                                            } => self.w.lookup(c, &s.board, key),
                                            _ => None,
                                        };
                                        let number = self.w.read(c, &s.board, pair.value);
                                        data.assign(
                                            pair.key,
                                            copied.unwrap_or(Cell {
                                                number,
                                                ..Cell::default()
                                            }),
                                        )
                                    }
                                    let parent = if child && c.producer > 0 {
                                        c.producer as usize
                                    } else {
                                        0
                                    };
                                    let id = self.grant(
                                        ctx,
                                        to,
                                        def,
                                        data,
                                        GrantInfo {
                                            parent,
                                            global: 0,
                                            icon: if icon { c.owner } else { 0 },
                                            physical: 0,
                                        },
                                    )?;
                                    if id > 0 && linked {
                                        s.links.push((s.interval, id, pc))
                                    }
                                    if id > 0 && lifetime_cast {
                                        let cast = if self.processing != 0 {
                                            self.processing
                                        } else {
                                            s.payload.cast
                                        };
                                        if cast == 0 {
                                            return Err(Fault::Unsupported(
                                                "grant without cast scope",
                                            ));
                                        }
                                        if let Some(b) =
                                            self.w.buffs.iter_mut().find(|b| b.id == id)
                                        {
                                            b.lifetime_cast = cast
                                        }
                                    }
                                }
                            }
                        }
                    }
                    self.active.pop();
                }
                Op::Remove {
                    count,
                    limited,
                    ref target,
                    ref source,
                    ref filter,
                    specific,
                    reason,
                    ref ids,
                    ref tags,
                    mode,
                } => {
                    let owners = self.targets(c, s, target);
                    let sources = self.targets(c, s, filter);
                    let from = self
                        .targets(c, s, source)
                        .first()
                        .copied()
                        .unwrap_or(c.source);
                    let limit = if limited {
                        self.w.read(c, &s.board, count).trunc() as usize
                    } else {
                        usize::MAX
                    };
                    for owner in owners {
                        if !tags.is_empty() {
                            let batch = self
                                .w
                                .buffs
                                .iter()
                                .filter(|b| {
                                    b.registered
                                        && !b.dead
                                        && b.owner == owner
                                        && (!specific || sources.first() == Some(&b.ctx.source))
                                        && matches(tags, mode, |k| {
                                            self.p.effects[b.def - 1].tags.contains(&k)
                                        })
                                })
                                .map(|b| b.id)
                                .collect::<Vec<_>>();
                            self.remove_batch(&batch, limit, reason, from, c.cast)?;
                        }
                        for id in ids {
                            let batch = self
                                .w
                                .buffs
                                .iter()
                                .filter(|b| {
                                    b.registered
                                        && !b.dead
                                        && b.owner == owner
                                        && (!specific || sources.first() == Some(&b.ctx.source))
                                        && self.p.effects[b.def - 1].id == *id
                                })
                                .map(|b| b.id)
                                .collect::<Vec<_>>();
                            self.remove_batch(&batch, limit, reason, from, c.cast)?;
                        }
                    }
                }
                Op::ForceStatus { .. } => {
                    if !self.force_status(c, s, pc)? {
                        return Ok(false);
                    }
                }
                Op::Inflict {
                    element,
                    ref target,
                    who,
                    ref source,
                    attachment,
                    burst,
                    extra,
                    inverse,
                } => {
                    let from = match source.first() {
                        None => Some(who),
                        Some(query) => self
                            .targets(c, s, query)
                            .into_iter()
                            .find(|id| !is_point(*id)),
                    };
                    if let Some(source) = from {
                        if source != who {
                            return Err(Fault::Unsupported("infliction with a different source"));
                        }
                        for to in self.targets(c, s, target) {
                            if !is_point(to) {
                                self.inflict(
                                    Context { source, ..c },
                                    to,
                                    element,
                                    attachment,
                                    burst,
                                    extra,
                                    inverse,
                                )?
                            }
                        }
                    }
                }
                Op::Burst { element } => {
                    s.burst = element;
                    self.dispatch(
                        c.source,
                        Signal::beforeOutputSpellBurst,
                        Payload {
                            element,
                            source: c.source,
                            target: c.owner,
                            cast: c.cast,
                            ..Payload::default()
                        },
                    )?
                }
                Op::TeamEnergy { coefficient } => self.team_energy(c, coefficient)?,
                Op::Sp {
                    value,
                    coef,
                    refund,
                    source,
                    method,
                } => {
                    let base = self.w.read(c, &s.board, value) * self.w.read(c, &s.board, coef);
                    self.gain_sp(c, base, refund, source, method)?;
                }
                Op::FinisherSp {
                    ref from,
                    ref target,
                    recovery,
                    coef,
                    source,
                    method,
                } => {
                    let Some(actor) = self
                        .targets(c, s, from)
                        .into_iter()
                        .find(|id| !is_point(*id))
                    else {
                        return Ok(false);
                    };
                    if self
                        .targets(c, s, target)
                        .into_iter()
                        .find(|id| !is_point(*id))
                        != Some(ENEMY)
                    {
                        return Ok(false);
                    }
                    let factor = self.w.read(c, &s.board, coef) as f32;
                    let gain = (recovery * factor as f64) as f32;
                    self.gain_sp(
                        Context { source: actor, ..c },
                        gain as f64,
                        false,
                        source,
                        method,
                    )?;
                }
                Op::SkillType { skill, category } => {
                    let buff = self
                        .w
                        .buffs
                        .iter_mut()
                        .find(|b| b.id == c.producer as usize)
                        .ok_or(Fault::Unsupported("unowned skill type"))?;
                    buff.types.push((skill, category))
                }
            }
            pc = node.next
        }
        Ok(true)
    }
}
