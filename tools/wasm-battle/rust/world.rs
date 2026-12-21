use super::*;

impl Engine<'_> {
    pub fn base_additions(&self, owner: usize, key: usize) -> f64 {
        let mut total = 0.;
        for index in self.w.active_modifiers(owner) {
            let b = &self.w.buffs[index];
            for (i, m) in self.p.effects[b.def - 1].modifiers.iter().enumerate() {
                if m.attribute == key && m.slot == Slot::BaseAddition {
                    for _ in 0..b.layers {
                        total += b.mods[i]
                    }
                }
            }
        }
        total
    }
    pub fn intensity(&self, id: usize) -> f64 {
        (self.p.actors[id - 1].arts + self.base_additions(id, self.p.arts_key)).max(0.)
    }
    pub fn advance(&mut self, stop: i32) -> Result {
        if !self.w.started {
            self.w.started = true;
            for a in 1..=self.p.actors.len() {
                let ctx = Context::actor(a);
                self.initialize(ctx, &self.p.actors[a - 1].initializers, 0)?;
            }
            emit!(self, SpawnEnemy);
            self.manual_control()?;
            self.submit()?;
        }
        // 对应 CombatFramePipeline。新建对象是否在本帧 Tick 取决于所在子系统的遍历时点。
        while self.w.frame < stop {
            self.w.frame += 1;
            self.update_clocks();
            self.manual_control()?;
            for i in 0..self.w.markers.len() {
                let marker = &self.w.markers[i];
                let delta = if marker.global {
                    DT * self.global_scale()
                } else {
                    self.delta(marker.owner)
                };
                self.w.markers[i].remaining -= delta;
            }
            self.w.markers.retain(|item| item.remaining >= -EPS);
            self.recover();
            self.tick_party()?;
            self.advance_objects()?;
            self.move_shots()?;
            let limit = self.w.next_object;
            self.tick_buffs(ENEMY)?;
            self.tick_poise()?;
            self.recycle(ENEMY);
            self.release_affixes()?;
            self.tick_windows();
            self.submit()?;
            for owner in 1..=self.p.actors.len() {
                self.tick_buffs(owner)?;
                self.advance_skill(owner)?;
                self.recycle(owner);
            }
            self.shot_actions(limit)?;
            self.release_affixes()?;
        }
        Ok(())
    }
    pub fn initialize(&mut self, ctx: Context, list: &[Initializer], definition: usize) -> Result {
        for init in list {
            let mut scope = Scope {
                board: Board::defaults(&init.board, 0),
                ..Scope::default()
            };
            let c = Context {
                origin: init.origin,
                cast: 0,
                skill: 0,
                ..ctx
            };
            self.execute(c, &mut scope, init.enable)?;
            self.execute(c, &mut scope, init.entry)?;
            emit!(self, Initializer, c.owner, init.origin, definition);
        }
        Ok(())
    }
    pub fn dispatch(&mut self, who: usize, event: usize, payload: Payload) -> Result {
        let hooks = if who == ENEMY {
            &[][..]
        } else if who <= self.p.actors.len() {
            &self.p.actors[who - 1].hooks
        } else if let Some(obj) = self.w.object(who).filter(|o| o.def != 0) {
            &self.p.summons[obj.def - 1].hooks
        } else {
            return Ok(());
        };
        let mut queue = Vec::new();
        for h in hooks.iter().filter(|h| h.event == event) {
            queue.push((h, 0))
        }
        for b in self
            .w
            .buffs
            .iter()
            .filter(|b| b.owner == who && b.enabled && !b.dead)
        {
            for h in self.p.effects[b.def - 1]
                .hooks
                .iter()
                .filter(|h| h.event == event)
            {
                queue.push((h, b.id))
            }
        }
        if queue.len() > 1 {
            queue.sort_by(|a, b| b.0.priority.cmp(&a.0.priority))
        }
        for (h, buff) in queue {
            let input = if h.input_source {
                payload.source
            } else {
                payload.target
            };
            let (ctx, board) = if buff != 0 {
                let Some(b) = self
                    .w
                    .buffs
                    .iter()
                    .find(|b| b.id == buff && b.enabled && !b.dead)
                else {
                    continue;
                };
                (
                    Context {
                        producer: buff as i32,
                        owner: who,
                        input,
                        skill: 0,
                        ..b.ctx
                    },
                    b.scope.board.clone(),
                )
            } else {
                let mut c = Context {
                    origin: h.origin,
                    input,
                    ..Context::actor(who)
                };
                if who > self.p.actors.len() {
                    let Some(e) = self.w.object(who) else { break };
                    c.producer = -(who as i32);
                    c.source = e.ctx.source
                }
                (c, Board::defaults(&h.board, 0))
            };
            let mut scope = Scope {
                board,
                payload,
                ..Scope::default()
            };
            if h.trigger != 0 {
                scope.group(
                    self.p.trigger_key,
                    vec![if h.trigger == 1 {
                        payload.source
                    } else {
                        payload.target
                    }],
                )
            }
            self.execute(ctx, &mut scope, h.pc)?;
        }
        self.combo_event(event, payload)
    }
}
