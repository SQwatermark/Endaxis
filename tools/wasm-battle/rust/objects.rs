use super::*;

impl Engine<'_> {
    pub fn spawn(
        &mut self,
        c: Context,
        pc: usize,
        target: usize,
        scope: &mut Scope,
        ttl: Option<f64>,
    ) -> Result {
        let Op::Spawn {
            definition,
            child,
            key,
            inherit,
            ref assign,
            ..
        } = self.p.code[pc - 1].op
        else {
            unreachable!()
        };
        let def = &self.p.summons[definition - 1];
        let mut args = Board::default();
        for pair in assign {
            let value = self.w.read(c, &scope.board, pair.value);
            args.assign(
                pair.key,
                Cell {
                    number: value,
                    ..Cell::default()
                },
            )
        }
        let base = args.read(def.ttl);
        let life = if base < 0. { base } else { ttl.unwrap_or(base) };
        let limit = args.read(def.max);
        if limit != -1. {
            if limit <= 0. || limit.fract() != 0. {
                return Err(Fault::Unsupported("invalid summon limit"));
            }
            let group: Vec<_> = self
                .w
                .objects
                .iter()
                .filter(|o| o.def > 0 && self.p.summons[o.def - 1].id == def.id)
                .map(|o| o.id)
                .collect();
            for &oldest in group
                .iter()
                .take((group.len() + 1).saturating_sub(limit as usize))
            {
                self.dispose(oldest, Reason::stackingLimit)?;
            }
        }
        let mut board = Board::defaults(&def.board, 0);
        board.extend(&args);
        self.w.next_object += 1;
        let id = self.w.next_object;
        let ctx = Context {
            owner: id,
            skill: child,
            input: target,
            producer: -(id as i32),
            ..c
        };
        self.w.objects.push(Object {
            id,
            ending: None,
            def: definition,
            ctx,
            board,
            lifetime: life,
            remaining: life,
            shot: None,
            last_buff: 0,
        });
        if key != 0 {
            scope.group(key, vec![id])
        }
        emit!(self, Spawn, id, c.source, c.cast, c.producer, definition, child, life);
        self.initialize(Context { source: id, ..ctx }, &def.initializers, definition)?;
        emit!(self, Child, id, c.source, definition, child);
        self.begin(ctx, inherit.then_some(&scope.board))?;
        Ok(())
    }
    pub fn advance_objects(&mut self) -> Result {
        let ids: Vec<_> = self
            .w
            .objects
            .iter()
            .filter(|o| o.def != 0)
            .map(|o| o.id)
            .collect();
        for id in ids {
            let dt = self.delta(id);
            let Some(o) = self.w.objects.iter_mut().find(|o| o.id == id) else {
                continue;
            };
            // Kill 只进入待回收期。下一次实体更新才检查延迟，并中断尚在施放的子技能。
            if let Some(elapsed) = &mut o.ending {
                *elapsed += dt;
                if *elapsed >= self.p.summons[o.def - 1].release - EPS {
                    self.dispose(id, Reason::explicit)?
                }
                continue;
            }
            if o.remaining >= 0. {
                o.remaining -= dt;
                if o.remaining <= 0. {
                    self.dispose(id, Reason::durationExpired)?;
                    continue;
                }
            }
            self.tick_buffs(id)?;
            if !self.w.object(id).is_some_and(|o| o.ending.is_none()) {
                continue;
            }
            self.advance_skill(id)?;
            self.recycle(id)
        }
        Ok(())
    }
    pub fn dispose(&mut self, id: usize, reason: usize) -> Result {
        let Some(obj) = self.w.object(id) else {
            return Ok(());
        };
        let actor = obj.ctx.source;
        let def = obj.def;
        self.interrupt(id, 0, false)?;
        self.dispatch(
            actor,
            Signal::abilityEntityFinished,
            Payload {
                target: id,
                ..Payload::default()
            },
        )?;
        self.release_buffs(id)?;
        self.w.objects.retain(|o| o.id != id);
        self.ignore_global(id, false);
        emit!(self, Dispose, id, actor, def, reason);
        Ok(())
    }
}
