use super::*;

impl Engine<'_> {
    pub fn end_party(&mut self, id: usize) -> Result {
        let Some(i) = self.w.party.iter().position(|p| p.id == id) else {
            return Ok(());
        };
        // 先摘除父状态，再依次清理各队员上的镜像。结束动作仍可能消费同一父状态。
        let party = self.w.party.remove(i);
        for child in party.children {
            self.finish(child, Reason::other)?
        }
        Ok(())
    }
    pub fn tick_party(&mut self) -> Result {
        if self.w.party.is_empty() {
            return Ok(());
        }
        let delta = DT * self.global_scale();
        let mut ended = Vec::new();
        for p in &mut self.w.party {
            if p.remaining < 0. {
                continue;
            }
            p.remaining -= delta;
            if p.remaining <= 1e-8 {
                ended.push(p.id)
            }
        }
        for id in ended {
            self.end_party(id)?
        }
        Ok(())
    }
    pub fn add_party(&mut self, pc: usize, c: Context, s: &Scope) -> Result {
        let Op::GrantGlobal {
            id: key,
            cap,
            duration,
            ref board,
            ref bind,
            ref grants,
        } = self.p.code[pc - 1].op
        else {
            unreachable!()
        };
        let mut data = Board::defaults(board, 0);
        for item in bind {
            data.assign(
                item.key,
                Cell {
                    number: self.w.read(c, &s.board, item.value),
                    ..Cell::default()
                },
            )
        }
        if cap != 0 {
            let mut iter = self.w.party.iter().filter(|p| p.key == key);
            if let Some(first) = iter.next() {
                if 1 + iter.count() >= cap {
                    self.end_party(first.id)?
                }
            }
        }
        self.w.next_party += 1;
        let id = self.w.next_party;
        self.w.party.push(PartyEffect {
            id,
            key,
            remaining: data.read(duration),
            children: Vec::new(),
        });
        let origin = if c.origin != 0 {
            c.origin
        } else if c.cast != 0 {
            self.p.inputs[c.cast - 1].origin
        } else {
            return Err(Fault::Unsupported("party effect origin"));
        };
        emit!(self, GlobalBuff, id, key, c.source, c.cast, c.producer, origin);
        let ctx = Context {
            source: c.source,
            owner: c.owner,
            input: c.input,
            origin,
            ..Context::default()
        };
        for owner in (1..=self.p.actors.len()).rev() {
            for g in grants {
                let def = data.read(g.effect) as usize;
                let mut child = Board::defaults(&self.p.effects[def - 1].initial, 0);
                for a in &g.assign {
                    child.assign(
                        a.key,
                        Cell {
                            number: data.read(a.value),
                            ..Cell::default()
                        },
                    )
                }
                let handle = self.grant(
                    ctx,
                    owner,
                    def,
                    child,
                    GrantInfo {
                        global: id,
                        ..GrantInfo::default()
                    },
                )?;
                if let Some(p) = self.w.party.iter_mut().find(|p| p.id == id) {
                    if handle > 0 {
                        p.children.push(handle)
                    }
                } else {
                    if handle > 0 {
                        self.finish(handle, Reason::other)?
                    }
                    return Ok(());
                }
            }
        }
        Ok(())
    }
    pub fn release_affixes(&mut self) -> Result {
        if self.w.affixes.is_empty() {
            return Ok(());
        }
        let mut i = 0;
        while i < self.w.affixes.len() {
            let id = self.w.affixes[i];
            let Some(b) = self.w.buffs.iter().find(|b| b.id == id && !b.dead) else {
                self.w.affixes.remove(i);
                continue;
            };
            let cast = b.affix;
            let owner = b.owner;
            if self.w.skills.iter().any(|r| r.ctx.cast == cast)
                || self
                    .w
                    .objects
                    .iter()
                    .any(|o| o.ctx.cast == cast && o.ctx.source == owner)
                || self
                    .w
                    .buffs
                    .iter()
                    .any(|a| a.affix == 0 && a.ctx.cast == cast && a.ctx.source == owner)
            {
                i += 1;
                continue;
            }
            self.w.affixes.remove(i);
            self.finish(id, Reason::other)?;
        }
        Ok(())
    }
}
