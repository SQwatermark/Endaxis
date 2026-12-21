use super::*;

fn round_frame(n: f64) -> f64 {
    n.round_ties_even()
}

impl Engine<'_> {
    pub fn add_sp(&mut self, c: Context, value: f64) {
        let old = self.w.sp;
        self.w.sp = (old + value).min(self.p.max_sp);
        if c.cast != 0 || self.w.sp != old {
            emit!(self, Sp, c.cast, c.owner, c.producer, 1, value, old, self.w.sp)
        }
    }
    pub fn gain_sp(
        &mut self,
        c: Context,
        base: f64,
        refund: bool,
        source: usize,
        method: usize,
    ) -> Result {
        let before = self.w.sp;
        let requested = base * self.p.sp_efficiency;
        self.w.sp = (before + requested).min(self.p.max_sp);
        if refund {
            self.w.returned += self.w.sp - before
        }
        emit!(
            self, Sp, c.cast, c.source, c.producer, 1, base, before, self.w.sp, source, method,
            requested, c.origin
        );
        if requested > 0. {
            self.dispatch(
                c.source,
                Signal::skillSpGained,
                Payload {
                    source: c.source,
                    target: c.source,
                    cast: c.cast,
                    requested,
                    actual: self.w.sp - before,
                    sp_type: source,
                    sp_method: method,
                    ..Payload::default()
                },
            )?;
        }
        Ok(())
    }
    pub fn recover(&mut self) {
        if self.w.frame <= 0 {
            return;
        }
        let dt = DT * self.global_scale();
        if self.w.pause > 0.0001 {
            self.w.pause -= dt;
            return;
        }
        let old = self.w.sp;
        let gain = self.p.regen * dt;
        self.add_sp(Context::default(), gain);
        let overflow = gain - (self.w.sp - old);
        if self.w.returned > 0.0001 && overflow > 0.0001 {
            self.w.returned = (self.w.returned - overflow).max(0.)
        }
    }
    pub fn add_energy(&mut self, c: Context, id: usize, base: f64, payment: bool) {
        let actor = &self.p.actors[id - 1];
        let efficiency = (actor.efficiency + self.base_additions(id, self.p.energy_key)).max(0.);
        let m = &mut self.w.members[id - 1];
        let old = m.energy;
        let mut amount = base as f32;
        if !payment && base > 0. {
            amount = (amount as f64 * efficiency) as f32
        }
        let after = ((old + amount as f64) as f32)
            .max(0.)
            .min(actor.max_energy as f32);
        let applied = self.p.energy_on && (after - old as f32).abs() > 0.00001;
        if applied {
            m.energy = after as f64
        }
        emit!(
            self,
            Energy,
            c.cast,
            c.source,
            id,
            c.producer,
            base,
            amount,
            old,
            m.energy,
            applied as u8,
            payment as u8
        );
    }
    pub fn team_energy(&mut self, c: Context, coef: f64) -> Result {
        if c.cast == 0 {
            return Err(Fault::Unsupported("team energy without cost origin"));
        }
        let paid = self.w.non_returned[c.cast - 1] as f32;
        for member in 1..=self.p.actors.len() {
            let rate = if member == c.source {
                self.p.energy_self
            } else {
                self.p.energy_other
            };
            let base = coef as f32 * paid * rate as f32;
            self.add_energy(c, member, base as f64, false)
        }
        Ok(())
    }
    fn check_cost(&mut self, ctx: Context, pay: bool) {
        if ctx.owner > self.p.actors.len() {
            return;
        }
        let k = &self.p.skills[ctx.skill - 1];
        let energy = self.w.members[ctx.owner - 1].energy;
        if (k.sp > 0. && self.w.timing[ctx.cast - 1] >= 0 && self.w.sp + 0.0001 < k.sp)
            || (k.energy > 0. && energy + 0.0001 < k.energy)
        {
            emit!(
                self,
                CostMissing,
                ctx.cast,
                pay as u8,
                k.sp,
                self.w.sp,
                k.energy,
                energy
            )
        }
    }
    fn payment(&mut self, c: Context) {
        self.check_cost(c, true);
        let k = &self.p.skills[c.skill - 1];
        let mut paid = 0.;
        let real = c.owner <= self.p.actors.len();
        if k.sp > 0.0001 && self.w.timing[c.cast - 1] >= 0 {
            let before = self.w.sp;
            let refund = k.sp.min(self.w.returned);
            paid = k.sp - refund;
            self.w.returned -= refund;
            self.w.sp -= k.sp;
            self.w.pause = self.p.pause;
            self.w.non_returned[c.cast - 1] = paid;
            emit!(self, Sp, c.cast, c.owner, c.producer, 0, -k.sp, before, self.w.sp)
        }
        if k.energy > 0. {
            self.add_energy(c, c.owner, -k.energy, true)
        }
        let energy = if real {
            self.w.members[c.owner - 1].energy
        } else {
            0.
        };
        emit!(self, Cost, c.owner, c.cast, c.skill, paid, self.w.sp, energy)
    }
    pub fn skill_signal(&mut self, c: Context, event: usize) -> Result {
        let k = &self.p.skills[c.skill - 1];
        self.dispatch(
            c.owner,
            event,
            Payload {
                source: c.owner,
                target: c.owner,
                cast: c.cast,
                category: k.category,
                element: k.element,
                skill_id: k.id,
                ..Payload::default()
            },
        )
    }
    pub fn skill_ended(&mut self, c: Context, interrupted: bool) -> Result {
        if interrupted {
            self.skill_signal(c, Signal::skillInterrupted)?
        }
        self.skill_signal(c, Signal::skillEnd)
    }
    pub fn interrupt(&mut self, owner: usize, next: usize, by_control: bool) -> Result {
        self.interrupt_host(owner, None, next, by_control)
    }
    pub fn interrupt_host(
        &mut self,
        owner: usize,
        callback: Option<usize>,
        next: usize,
        by_control: bool,
    ) -> Result {
        let Some(i) = self
            .w
            .skills
            .iter()
            .position(|v| v.ctx.owner == owner && v.callback == callback)
        else {
            return Ok(());
        };
        let mut run = self.w.skills.remove(i);
        let c = run.ctx;
        run.scope.successor = next;
        self.end_timeline(
            c,
            &mut run.scope,
            &mut run.timeline,
            &self.p.skills[c.skill - 1].timeline,
        )?;
        emit!(
            self,
            Interrupt,
            owner,
            c.cast,
            c.skill,
            next,
            by_control as u8
        );
        self.skill_ended(c, true)
    }
    fn basic_route(&self, actor: usize, scope: Option<&Scope>) -> usize {
        let from_buff = self
            .w
            .buffs
            .iter()
            .find(|b| b.owner == actor && b.enabled && !b.dead && !b.scope.mappings.is_empty());
        let offset = self.w.members[actor - 1].chain.offset;
        from_buff
            .and_then(|b| b.scope.mappings.first())
            .or_else(|| scope.and_then(|s| s.mappings.first()))
            .map(|v| v.1)
            .unwrap_or(if offset != 0 {
                offset
            } else {
                self.p.actors[actor - 1].basic
            })
    }
    fn resolve_slot(&self, actor: usize, slot: &SkillSlot) -> usize {
        self.w.members[actor - 1]
            .replacements
            .iter()
            .find(|v| v.0 == slot.key)
            .map_or(slot.skill, |v| v.2)
    }
    fn boundary_ready(&self, run: &Cast, k: &Skill, finished: bool) -> bool {
        if k.exclusive < 0. {
            return false;
        }
        let actor = run.ctx.owner;
        let basic = k.category == Category::basicAttack;
        if finished {
            return !basic || k.follow != 0;
        }
        let target = self.basic_route(actor, Some(&run.scope));
        let routable = |key: usize| {
            key == target
                || self.p.actors[actor - 1]
                    .slots
                    .iter()
                    .any(|s| self.resolve_slot(actor, s) == key)
        };
        let allowed = run.scope.allowed.iter().any(|&(_, key)| {
            if k.follow != 0 {
                key == k.follow && routable(key)
            } else if basic {
                routable(key)
            } else {
                key == target
            }
        });
        allowed
            || ((run.scope.interruptible || run.timeline.local > k.exclusive + 0.0003)
                && (k.follow == 0 || routable(k.follow)))
    }
    fn tick_skill(&mut self, run: &mut Cast, delta: f64) -> Result<bool> {
        let c = run.ctx;
        let k = &self.p.skills[c.skill - 1];
        run.timeline.local += delta * 30.;
        if !run.paid && run.timeline.local >= k.cost_frame {
            run.paid = true;
            self.payment(c);
            self.skill_signal(c, Signal::afterSkillApplyCost)?
        }
        // 跳转只移动后续调度游标。本轮已到期的集合以上一次进入 Tick 的帧号为准。
        if k.category != Category::auxiliary
            && k.exclusive >= 0.
            && (run.timeline.local > k.exclusive + 0.0003 || run.scope.interruptible)
        {
            let chain = &mut self.w.members[c.owner - 1].chain;
            if chain.trigger == k.id {
                chain.countdown = true
            }
        }
        let outcome =
            self.tick_timeline(c, &mut run.scope, &mut run.timeline, &k.timeline, delta)?;
        if matches!(outcome, Tick::Interrupted) {
            return Ok(false);
        }
        let finished = matches!(outcome, Tick::End) || run.timeline.local >= k.duration;
        if finished {
            self.end_timeline(c, &mut run.scope, &mut run.timeline, &k.timeline)?;
            emit!(self, End, c.owner, c.cast, c.skill);
            self.skill_ended(c, false)?
        }
        if !run.boundary && k.category != Category::auxiliary {
            if self.boundary_ready(run, k, finished) {
                run.boundary = true;
                emit!(self, Boundary, c.cast, round_frame(run.timeline.local))
            }
        }
        Ok(!finished)
    }
    pub fn begin(&mut self, ctx: Context, inherit: Option<&Board>) -> Result {
        self.begin_cast(ctx, inherit, None, None)
    }
    pub fn begin_cast(
        &mut self,
        ctx: Context,
        inherit: Option<&Board>,
        pending: Option<&Window>,
        callback: Option<usize>,
    ) -> Result {
        let k = &self.p.skills[ctx.skill - 1];
        let mut board = Board::defaults(&k.board, ctx.skill);
        if let Some(parent) = inherit {
            board.extend(parent)
        }
        let mut run = Cast {
            ctx,
            callback,
            scope: Scope {
                board,
                ..Scope::default()
            },
            timeline: Timeline::new(k.timeline.len()),
            paid: false,
            boundary: false,
            began: self.w.frame,
        };
        if let Some(window) = pending.filter(|v| v.trigger != NONE) {
            run.scope.group(self.p.trigger_key, vec![window.trigger]);
            if let Some(values) = &window.assign {
                run.scope.board.extend(values)
            }
        }
        if k.smart != 0 {
            let who = if k.enemy {
                ENEMY
            } else if let Some(window) = pending {
                if k.use_trigger {
                    window.trigger
                } else {
                    window.input
                }
            } else {
                ENEMY
            };
            if self.w.exists(who) {
                run.scope.group(k.smart, vec![who])
            }
        }
        self.reserve_cooldown(ctx);
        self.check_cost(ctx, false);
        emit!(self, Start, ctx.owner, ctx.cast, ctx.skill);
        if self.tick_skill(&mut run, 0.)? {
            self.w.skills.push(run)
        }
        Ok(())
    }
    pub fn advance_skill(&mut self, owner: usize) -> Result {
        self.advance_host(owner, None)
    }
    pub fn advance_host(&mut self, owner: usize, callback: Option<usize>) -> Result {
        let elapsed = self.cooldown_frames();
        let global_dt = DT * self.global_scale() * 30.;
        let mut order = 0;
        if let Some(i) = self
            .w
            .skills
            .iter()
            .position(|v| v.ctx.owner == owner && v.callback == callback)
        {
            order = self.p.skills[self.w.skills[i].ctx.skill - 1].order;
            self.advance_cooldowns(owner, elapsed, 0, order);
            let mut run = self.w.skills.remove(i);
            let dt = if run.began == self.w.frame {
                0.
            } else {
                self.delta(owner)
            };
            if self.tick_skill(&mut run, dt)? {
                if owner <= self.p.actors.len() {
                    self.record_attack(owner, run.ctx.skill, run.timeline.local)
                }
                self.w.skills.push(run)
            }
        }
        self.advance_cooldowns(owner, elapsed, order, usize::MAX);
        if owner <= self.p.actors.len() {
            let chain = &mut self.w.members[owner - 1].chain;
            if chain.countdown {
                chain.remaining -= global_dt;
                if chain.remaining <= 0.0003 {
                    chain.countdown = false;
                    chain.offset = 0;
                    chain.trigger = 0
                }
            }
        }
        Ok(())
    }
    // 普攻到达记录帧后才把后继写入接续状态；插入技能保留它，直至可中断后倒计时结束。
    fn record_attack(&mut self, owner: usize, skill: usize, frame: f64) {
        let k = &self.p.skills[skill - 1];
        let chain = &mut self.w.members[owner - 1].chain;
        if !k.attack || chain.committed || k.record < 0. || frame + 0.0003 < k.record {
            return;
        }
        let seq = &self.p.actors[owner - 1].chain;
        if seq.is_empty() {
            return;
        }
        let next = seq
            .iter()
            .position(|&v| v == k.id)
            .map_or(0, |pos| (pos + 1) % seq.len());
        *chain = AttackChain {
            target: seq[next],
            committed: true,
            ..AttackChain::default()
        };
    }
    fn priority(&self, owner: usize, key: usize, fallback: usize) -> usize {
        self.w
            .buffs
            .iter()
            .rev()
            .filter(|b| b.owner == owner && b.enabled && !b.dead)
            .find_map(|b| b.types.iter().rev().find(|p| p.0 == key).map(|p| p.1))
            .unwrap_or(fallback)
    }
    pub fn submit(&mut self) -> Result {
        while self.w.next < self.p.inputs.len() && self.w.timing[self.w.next] == self.w.frame {
            let input = &self.p.inputs[self.w.next];
            let actor = input.actor;
            let cast = self.w.next + 1;
            self.w.next += 1;
            let k = &self.p.skills[input.skill - 1];
            if input.automatic || input.by_skill {
                self.change_control(actor, cast, input.by_skill)?
            }
            let c = Context {
                cast,
                skill: input.skill,
                input: if k.default_owner { actor } else { ENEMY },
                ..Context::actor(actor)
            };
            let old = self.w.skills.iter().find(|v| v.ctx.owner == actor);
            let definition = &self.p.actors[actor - 1];
            let actual = match k.category {
                Category::basicAttack | Category::finisher
                    if definition.breaking != 0
                        && self.w.finisher != 0
                        && self
                            .w
                            .buffs
                            .iter()
                            .any(|b| b.id == self.w.finisher && b.enabled && !b.dead) =>
                {
                    definition.breaking
                }
                Category::basicAttack | Category::finisher => {
                    self.basic_route(actor, old.map(|r| &r.scope))
                }
                _ => definition
                    .slots
                    .iter()
                    .find(|s| s.category == k.category)
                    .map_or(k.id, |s| self.resolve_slot(actor, s)),
            };
            if self.w.presentation {
                emit!(self, BlockedPresentation, cast)
            }
            if actual != k.id {
                emit!(self, Mismatch, cast, actual)
            }
            if let Some(r) = old {
                let prior = &self.p.skills[r.ctx.skill - 1];
                let priority = if actual == k.id {
                    k.priority
                } else {
                    definition
                        .catalog
                        .iter()
                        .find(|v| v.skill == actual)
                        .map_or(k.priority, |v| v.priority)
                };
                if k.category != Category::plungingAttack
                    && !r.scope.interruptible
                    && !r.scope.allowed.iter().any(|&(_, key)| key == actual)
                    && self.priority(actor, actual, priority)
                        <= self.priority(actor, prior.id, prior.priority)
                    && r.timeline.local <= prior.exclusive + 0.0003
                {
                    emit!(
                        self,
                        Blocked,
                        cast,
                        r.ctx.cast,
                        round_frame(r.timeline.local),
                        actual
                    )
                }
            }
            let previous = old.map(|r| &self.p.skills[r.ctx.skill - 1]);
            let pending = if k.category == Category::comboSkill {
                self.combo_start(c)
            } else {
                None
            };
            if let Some(prior) = previous {
                let chain = &mut self.w.members[actor - 1].chain;
                if actor == self.w.main
                    && k.preserve
                    && (prior.attack || chain.offset != 0)
                    && chain.target != 0
                    && self.p.offset_frames > 0.
                {
                    chain.offset = chain.target;
                    chain.trigger = k.id;
                    chain.remaining = self.p.offset_frames;
                    chain.countdown = false;
                }
                self.interrupt(actor, cast, false)?;
            }
            let chain = &mut self.w.members[actor - 1].chain;
            if k.attack {
                chain.committed = false;
                chain.target = k.id;
                self.record_attack(actor, input.skill, 0.);
            } else if !k.preserve {
                *chain = AttackChain::default()
            }
            self.processing = cast;
            self.skill_signal(c, Signal::beforeCastSkill)?;
            self.processing = 0;
            self.begin_cast(c, None, pending.as_ref(), None)?;
            if let Some(window) = pending {
                self.combo_end(c, window.seq)
            }
            emit!(self, Input, cast)
        }
        Ok(())
    }
}
