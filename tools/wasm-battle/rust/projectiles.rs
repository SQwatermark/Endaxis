use super::*;

fn valid_frame(frame: f64) -> bool {
    frame >= 0. && frame.fract() == 0. && frame <= 9007199254740991.
}

// 相同帧按回调声明顺序触发。投射物发射时固定动态帧号，恢复时沿用原游标。
impl Engine<'_> {
    pub fn launch(&mut self, c: Context, pc: usize, scope: &Scope) -> Result {
        let Op::Launch {
            ref schedule,
            inherit,
            targets,
            emitters,
            ref initial,
            ref assign,
            current,
            ..
        } = self.p.code[pc - 1].op
        else {
            unreachable!()
        };
        let group = |key| self.targets(c, scope, &Target::Group { key });
        let count = if emitters == 0 {
            1
        } else {
            group(emitters).len()
        };
        let selected = if targets == 0 {
            vec![if current { c.input } else { ENEMY }]
        } else {
            group(targets)
        };
        for _ in 0..count {
            let mut board = Board::defaults(initial, 0);
            for a in assign {
                board.assign(
                    a.key,
                    Cell {
                        number: self.w.read(c, &scope.board, a.value),
                        ..Cell::default()
                    },
                )
            }
            for &target in &selected {
                self.w.next_object += 1;
                let id = self.w.next_object;
                let mut times = Vec::new();
                let mut inputs = Vec::with_capacity(schedule.callbacks.len());
                for (i, cb) in schedule.callbacks.iter().enumerate() {
                    let mut previous = -1.;
                    for &value in &cb.trigger_frames {
                        let f = self.w.read(c, &scope.board, value);
                        if !valid_frame(f) || f <= previous {
                            return Err(Fault::Unsupported("invalid projectile callback frames"));
                        }
                        times.push((f, i));
                        previous = f;
                    }
                    use ProjectileCallbackEvent::*;
                    inputs.push(match cb.event {
                        Launch => id,
                        Block | Reach => self.w.point(),
                        Finish => NONE,
                        Hit => {
                            if current || cb.hit_kind == Some(ProjectileHitKind::Arrival) {
                                target
                            } else {
                                NONE
                            }
                        }
                    })
                }
                times.sort_by(|a, b| a.0.total_cmp(&b.0));
                let end = self.w.read(c, &scope.board, schedule.end_frame);
                if !valid_frame(end) || times.last().is_some_and(|t| t.0 > end) {
                    return Err(Fault::Unsupported("invalid projectile end"));
                }
                let shot = Flight {
                    pc,
                    end,
                    elapsed: 0.,
                    active: true,
                    marked: false,
                    did_hit: false,
                    schedule: times,
                    next: 0,
                    targets: inputs,
                    inherited: if inherit {
                        scope.board.clone()
                    } else {
                        Board::default()
                    },
                };
                self.w.objects.push(Object {
                    id,
                    ending: None,
                    ctx: c,
                    def: 0,
                    board: board.clone(),
                    lifetime: -1.,
                    remaining: end / 30.,
                    shot: Some(Box::new(shot)),
                    last_buff: 0,
                });
                emit!(self, Launch, c.cast, id, pc, c.producer);
                self.tick_shot(id, 0.)?;
            }
        }
        Ok(())
    }
    fn tick_shot(&mut self, id: usize, dt: f64) -> Result {
        let Some(index) = self.w.objects.iter().position(|o| o.id == id) else {
            return Ok(());
        };
        let o = &mut self.w.objects[index];
        let s = o.shot.as_mut().unwrap();
        if s.marked {
            for i in 0..s.targets.len() {
                self.interrupt_host(id, Some(i), 0, false)?;
            }
            self.release_buffs(id)?;
            self.w.objects.retain(|o| o.id != id);
            return Ok(());
        }
        let delta = dt as f32;
        if !s.active {
            o.remaining = (o.remaining as f32 - delta).max(0.) as f64;
            s.marked = o.remaining == 0.;
            return Ok(());
        }
        let Op::Launch {
            ref children,
            ref schedule,
            recycle,
            current,
            ..
        } = self.p.code[s.pc - 1].op
        else {
            unreachable!()
        };
        s.elapsed += delta as f64 * 30.;
        loop {
            // 回调可能产生新实体，不能跨回调持有容器的引用。
            let Some(o) = self.w.objects.iter_mut().find(|o| o.id == id) else {
                return Ok(());
            };
            let s = o.shot.as_mut().unwrap();
            let Some(&(_, i)) = s.schedule.get(s.next).filter(|t| t.0 <= s.elapsed) else {
                if s.elapsed >= s.end {
                    s.active = false;
                    o.remaining = recycle as f32 as f64
                }
                return Ok(());
            };
            s.next += 1;
            let mut input = s.targets[i];
            let cb = &schedule.callbacks[i];
            if cb.event == ProjectileCallbackEvent::Block
                && s.did_hit
                && schedule
                    .callbacks
                    .iter()
                    .any(|v| v.hit_kind == Some(ProjectileHitKind::CollisionOrBlock))
            {
                continue;
            }
            if cb.event == ProjectileCallbackEvent::Hit {
                if !current && cb.hit_kind != Some(ProjectileHitKind::Arrival) {
                    input = ENEMY
                }
                if input == NONE {
                    continue;
                }
                s.did_hit = true
            }
            let ctx = Context {
                owner: id,
                producer: -(id as i32),
                input,
                skill: children[i],
                ..o.ctx
            };
            let board = s.inherited.clone();
            if cb.event == ProjectileCallbackEvent::Hit && !self.w.exists(input) {
                continue;
            }
            self.interrupt_host(id, Some(i), 0, false)?;
            self.begin_cast(ctx, Some(&board), None, Some(i))?;
        }
    }
    pub fn move_shots(&mut self) -> Result {
        let ids: Vec<_> = self
            .w
            .objects
            .iter()
            .filter(|o| o.shot.is_some())
            .map(|o| o.id)
            .collect();
        for id in ids {
            self.tick_shot(id, self.delta(id))?
        }
        Ok(())
    }
    pub fn shot_actions(&mut self, limit: usize) -> Result {
        let ids: Vec<_> = self
            .w
            .objects
            .iter()
            .filter(|o| o.shot.is_some() && o.id <= limit)
            .map(|o| o.id)
            .collect();
        for id in ids {
            self.tick_buffs(id)?;
            if let Some(s) = self.w.object(id).and_then(|o| o.shot.as_ref()) {
                for i in 0..s.targets.len() {
                    self.advance_host(id, Some(i))?
                }
            }
            self.recycle(id)
        }
        Ok(())
    }
}
