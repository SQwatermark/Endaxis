use super::*;

// 图节点保留 f64 和倍率来源；原生复合状态配方在读表、增强和相乘后各舍入一次。
impl SettingItem {
    pub fn value(
        &self,
        column: f64,
        intensity: f64,
        catalog: bool,
    ) -> Option<(usize, f64, f64, f64)> {
        let round = |n: f64| if catalog { n as f32 as f64 } else { n };
        let i = round(column).round_ties_even() as usize;
        let base = round(*self.values.get(i.checked_sub(1)?)?);
        let factor = round(
            1. + if self.saturating {
                self.enhance * intensity / (self.denominator + intensity)
            } else {
                self.enhance * intensity
            },
        );
        Some((i, base, factor, round(base * factor)))
    }
}

impl Engine<'_> {
    // 强制反应先固定参数与计算来源，逐个目标检查可消费层数。消费会同步触发其它动作。
    pub fn force_status(&mut self, c: Context, s: &Scope, pc: usize) -> Result<bool> {
        let Op::ForceStatus {
            ref source,
            ref target,
            tag,
            native,
            layers,
            count,
            effect,
        } = self.p.code[pc - 1].op
        else {
            unreachable!()
        };
        let Some(source) = self
            .targets(c, s, source)
            .into_iter()
            .find(|id| !is_point(*id))
        else {
            return Ok(false);
        };
        let read = |operand| Cell {
            number: self.w.read(c, &s.board, operand).trunc(),
            calculation: self.w.calculation(c, &s.board, operand),
        };
        let layers = read(layers);
        let mut board = Board::defaults(&self.p.effects[effect - 1].initial, 0);
        board.assign(
            self.p.consumed_type,
            Cell {
                number: native as f64,
                ..Cell::default()
            },
        );
        board.assign(self.p.count_key, read(count));
        let amount = layers.number as usize;
        board.assign(self.p.consumed_layer, layers);
        for owner in self.targets(c, s, target) {
            if is_point(owner) {
                continue;
            }
            if amount > 0 {
                let mut total = 0;
                let matching: Vec<_> = self
                    .w
                    .buffs
                    .iter()
                    .filter(|b| {
                        b.owner == owner
                            && b.registered
                            && !b.dead
                            && self.p.effects[b.def - 1].tags.contains(&tag)
                    })
                    .map(|b| {
                        total += b.layers;
                        b.id
                    })
                    .collect();
                if total < amount {
                    continue;
                }
                self.remove_batch(&matching, amount, Reason::early, source, c.cast)?;
            }
            self.grant(
                Context { source, ..c },
                owner,
                effect,
                board.clone(),
                GrantInfo::default(),
            )?;
        }
        Ok(true)
    }
    fn attachment(&self, owner: usize) -> (usize, usize, usize) {
        for buff in &self.w.buffs {
            if buff.owner == owner && buff.registered && buff.enabled && !buff.dead {
                let element = self.p.effects[buff.def - 1].attachment;
                if element != 0 {
                    return (buff.id, element, buff.layers);
                }
            }
        }
        (0, 0, 0)
    }
    fn compound(
        &mut self,
        c: Context,
        who: usize,
        reaction: &Reaction,
        layers: usize,
    ) -> Result<usize> {
        let mut factory = Board::defaults(&reaction.initial, 0);
        let mut board = Board::defaults(&self.p.effects[reaction.def - 1].initial, 0);
        for (key, value) in [
            (self.p.consumed_type, reaction.native),
            (self.p.consumed_layer, layers),
            (self.p.count_key, layers),
        ] {
            let cell = Cell {
                number: value as f64,
                ..Cell::default()
            };
            factory.assign(key, cell.clone());
            board.assign(key, cell);
        }
        let intensity = self.intensity(c.source);
        for item in &reaction.items {
            if let Some((_, _, _, number)) = item.value(factory.read(item.column), intensity, true)
            {
                factory.assign(
                    item.key,
                    Cell {
                        number,
                        ..Cell::default()
                    },
                )
            }
        }
        for output in &reaction.outputs {
            let cell = factory
                .lookup(output.input)
                .ok_or(Fault::Unsupported("missing compound status input"))?;
            board.assign(output.output, cell);
        }
        if reaction.inherit != 0 {
            if let Some(b) = self.w.buffs.iter().find(|b| {
                b.owner == who
                    && b.registered
                    && !b.dead
                    && self.p.effects[b.def - 1].tags.contains(&reaction.inherit)
            }) {
                let key = self.p.corrosion_key;
                board.assign(key, b.scope.board.lookup(key).unwrap_or_default());
            }
        }
        self.grant(c, who, reaction.def, board, GrantInfo::default())
    }
    pub fn inflict(
        &mut self,
        c: Context,
        who: usize,
        element: usize,
        attachment: usize,
        burst: usize,
        extra: bool,
        inverse: bool,
    ) -> Result {
        if who != ENEMY {
            return Err(Fault::Unsupported("infliction on non-enemy"));
        }
        let payload = Payload {
            source: c.source,
            cast: c.cast,
            element,
            category: self.category(c.cast),
            target: who,
            ..Payload::default()
        };
        self.dispatch(c.source, Signal::beforeOutputInfliction, payload)?;
        self.dispatch(who, Signal::beforeTakeInfliction, payload)?;
        let (consumed, previous, layers) = self.attachment(who);
        if previous != 0 && previous != element {
            let recipe = self
                .p
                .reactions
                .iter()
                .find(|r| {
                    r.who == c.source
                        && r.element == element
                        && r.existing == previous
                        && r.inverse == inverse
                })
                .ok_or(Fault::Unsupported("missing compound status recipe"))?;
            self.remove_batch(&[consumed], usize::MAX, Reason::ignite, c.source, c.cast)?;
            let granted = self.compound(c, who, recipe, layers)?;
            if granted != 0 {
                emit!(
                    self, Converted, c.source, c.cast, who, element, consumed, granted, layers,
                    c.producer
                )
            }
        } else {
            if previous != 0 {
                let board = Board::defaults(&self.p.effects[burst - 1].initial, 0);
                self.grant(c, who, burst, board, GrantInfo::default())?;
            }
            let board = Board::defaults(&self.p.effects[attachment - 1].initial, 0);
            self.grant(c, who, attachment, board, GrantInfo::default())?;
        }
        self.dispatch(c.source, Signal::afterOutputInfliction, payload)?;
        self.dispatch(who, Signal::afterTakeInfliction, payload)?;
        let (_, current, count) = self.attachment(who);
        emit!(
            self,
            Inflict,
            c.source,
            c.cast,
            who,
            element,
            extra as u8,
            previous,
            layers,
            current,
            count
        );
        Ok(())
    }
}
