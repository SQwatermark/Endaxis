use super::*;

impl Engine<'_> {
    // 构筑面板也停在这里。开场被动、敌人出生和场景效果已生效，尚未提交首帧操作。
    pub fn initialize_environment(&mut self) -> Result {
        self.install_semantics()?;
        for a in 1..=self.p.actors.len() {
            let ctx = Context::actor(a);
            self.initialize(ctx, &self.p.actors[a - 1].initializers, 0)?;
        }
        self.enter_fight()?;
        self.w.started = true;
        self.advance_enemies()?;
        self.initialize_scene()
    }

    pub fn advance(&mut self, stop: i32) -> Result {
        if !self.w.started {
            self.initialize_environment()?;
            self.manual_control()?;
            self.consume_items()?;
            self.submit()?;
            self.external_events()?;
            self.flush_consumptions()?;
        }
        // 对应 CombatFramePipeline。新建对象是否在本帧 Tick 取决于所在子系统的遍历时点。
        while self.w.frame < stop {
            if self.timeline.recording.is_some() && self.jump_probe_complete() {
                break;
            }
            self.w.frame += 1;
            self.advance_enemies()?;
            self.advance_archery()?;
            self.update_clocks();
            self.manual_control()?;
            self.advance_knock_down()?;
            self.recover()?;
            self.tick_party()?;
            self.advance_objects()?;
            self.move_shots()?;
            let limit = self.w.next_object;
            for i in 0..self.w.enemies.len() {
                self.tick_buffs(enemy_id(i))?;
            }
            for i in 0..self.w.enemies.len() {
                let who = enemy_id(i);
                if self.w.enemy_alive(who) {
                    self.tick_poise(who)?;
                }
            }
            for i in 0..self.w.enemies.len() {
                self.recycle(enemy_id(i))?;
            }
            self.tick_windows();
            self.advance_centers();
            self.consume_items()?;
            self.submit()?;
            for owner in 1..=self.p.actors.len() {
                self.advance_skill(owner)?;
            }
            self.shot_actions(limit)?;
            self.external_events()?;
            self.flush_consumptions()?;
        }
        Ok(())
    }
    pub fn initialize(&mut self, ctx: Context, list: &[Initializer], definition: usize) -> Result {
        for init in list {
            let mut scope = Scope {
                board: Board::defaults(&init.board, 0),
                ..Scope::default()
            };
            scope.board.apply_text(&init.text);
            if init.equipment != 0 {
                self.bind_equipment(ctx.owner, init.equipment, &mut scope)?;
            }
            let c = Context {
                origin: init.origin,
                skill: 0,
                ..ctx
            };
            if !self.execute(c, &mut scope, init.enable)? {
                return Err(Fault::Unsupported("ability enable sequence rejected"));
            }
            if init.equipment != 0 {
                self.enable_equipment(scope.semantic_host)?;
            }
            self.instant(c, &mut scope, init.entry)?;
            if init.passive {
                self.keep_passive(c, scope);
            }
            if init.notify {
                self.log.record(
                    self.w.frame,
                    Event::Initializer {
                        owner: c.owner,
                        origin: init.origin,
                        definition,
                    },
                );
            }
        }
        Ok(())
    }
}
