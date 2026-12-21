use super::*;

// 运行时用不复用的句柄关联父子关系。面向回执的实例号由各自容器分配。
impl Engine<'_> {
    fn locate(&self, id: usize) -> Option<usize> {
        self.w.buffs.iter().position(|b| b.id == id && !b.dead)
    }
    fn buff_group(&self, owner: usize, def: usize) -> Vec<usize> {
        self.w
            .buffs
            .iter()
            .filter(|b| {
                !b.dead
                    && b.owner == owner
                    && self.p.effects[b.def - 1].group == self.p.effects[def - 1].group
            })
            .map(|b| b.id)
            .collect()
    }
    fn phase(&mut self, id: usize, programs: &[usize]) -> Result {
        self.phase_with_input(id, programs, None)
    }
    pub fn phase_with_input(
        &mut self,
        id: usize,
        programs: &[usize],
        input: Option<usize>,
    ) -> Result {
        if programs.is_empty() {
            return Ok(());
        }
        let Some(ix) = self.locate(id) else {
            return Ok(());
        };
        let b = &mut self.w.buffs[ix];
        let ctx = Context {
            owner: b.owner,
            input: input.unwrap_or(b.ctx.input),
            producer: id as i32,
            skill: 0,
            ..b.ctx
        };
        let mut scope = std::mem::take(&mut b.scope);
        for &pc in programs {
            self.execute(ctx, &mut scope, pc)?;
            if self.locate(id).is_none() {
                return Ok(());
            }
        }
        if let Some(ix) = self.locate(id) {
            self.w.buffs[ix].scope = scope
        }
        Ok(())
    }
    // 供 Buff 初次生效、层数变化、黑板写入共享。回调执行中最新黑板在当前动作作用域里。
    fn effects(&mut self, index: usize, board: Option<&Board>) {
        let b = &self.w.buffs[index];
        let id = b.id;
        let values = board.unwrap_or(&b.scope.board);
        for (i, &value) in b.mods.iter().enumerate() {
            emit!(self, Effect, id, i, value)
        }
        for (j, m) in self.p.effects[b.def - 1].damage.iter().enumerate() {
            let visible = if m.gate == 0 {
                true
            } else {
                let Op::Test {
                    condition: Check::Compare { left, right, op },
                } = self.p.code[m.gate - 1].op
                else {
                    unreachable!()
                };
                actions::compare(values.read(left), op, values.read(right))
            };
            for (k, part) in m.processors.iter().enumerate() {
                emit!(
                    self,
                    DamageEffect,
                    id,
                    j,
                    k,
                    values.read(part.addition),
                    visible as u8
                )
            }
        }
    }
    pub fn refresh(&mut self, c: Context, board: &Board) {
        if c.producer <= 0 || c.skill != 0 {
            return;
        }
        let id = c.producer as usize;
        let Some(i) = self.locate(id) else { return };
        let b = &mut self.w.buffs[i];
        let def = &self.p.effects[b.def - 1];
        if def.modifiers.is_empty() && def.damage.is_empty() {
            return;
        }
        self.w.next_modifier += 1;
        b.modifier_order = self.w.next_modifier;
        for (value, m) in b.mods.iter_mut().zip(&def.modifiers) {
            *value = board.read(m.value)
        }
        if b.owner > self.p.actors.len() {
            return;
        }
        let layers = b.layers;
        self.effects(i, Some(board));
        emit!(self, Changed, id, layers)
    }
    fn pulse(&mut self, id: usize, dt: f64) -> Result {
        let Some(ix) = self.locate(id) else {
            return Ok(());
        };
        let b = &mut self.w.buffs[ix];
        if !b.enabled || b.count == 0 || b.interval <= EPS {
            return Ok(());
        }
        b.next -= dt;
        if b.next > EPS {
            return Ok(());
        }
        let n = ((-b.next / b.interval).trunc().max(0.) as usize) + 1;
        b.next += n as f64 * b.interval;
        let entries = &self.p.effects[b.def - 1].trigger;
        for _ in 0..n {
            let Some(pos) = self.locate(id) else { break };
            let b = &mut self.w.buffs[pos];
            if !b.enabled || b.count == 0 {
                break;
            }
            b.count -= 1;
            self.phase(id, entries)?;
        }
        Ok(())
    }
    fn schedule(&mut self, id: usize, delta: Option<f64>) -> Result {
        let Some(pos) = self.locate(id) else {
            return Ok(());
        };
        let b = &mut self.w.buffs[pos];
        let intervals = &self.p.effects[b.def - 1].timeline;
        if intervals.is_empty() {
            return Ok(());
        }
        let ctx = Context {
            owner: b.owner,
            producer: id as i32,
            skill: 0,
            ..b.ctx
        };
        let mut scope = std::mem::take(&mut b.scope);
        let mut timeline = b.timeline.take();
        if let Some(dt) = delta {
            let t = timeline.get_or_insert_with(|| Box::new(Timeline::new(intervals.len())));
            t.local += dt * 30.;
            self.tick_timeline(ctx, &mut scope, t, intervals, dt)?;
        } else if let Some(mut t) = timeline.take() {
            self.end_timeline(ctx, &mut scope, &mut t, intervals)?;
        }
        if let Some(ix) = self.locate(id) {
            self.w.buffs[ix].scope = scope;
            self.w.buffs[ix].timeline = timeline
        }
        Ok(())
    }
    fn replace_slots(&mut self, id: usize, on: bool) -> Result {
        let Some(pos) = self.locate(id) else {
            return Ok(());
        };
        let b = &self.w.buffs[pos];
        let owner = b.owner;
        let changes = &self.p.effects[b.def - 1].replacements;
        for i in 0..changes.len() {
            let change = &changes[if on { i } else { changes.len() - 1 - i }];
            let Some(member) = owner
                .checked_sub(1)
                .and_then(|index| self.w.members.get_mut(index))
            else {
                return Err(Fault::Unsupported("replacement owner"));
            };
            let base = self.p.actors[owner - 1]
                .slots
                .iter()
                .find(|a| a.key == change.slot)
                .ok_or(Fault::Unsupported("replacement slot"))?;
            let current = member
                .replacements
                .iter()
                .find(|v| v.0 == base.key)
                .copied();
            let previous = current.map_or(base.skill, |v| v.2);
            member.replacements.retain(|v| v.0 != base.key);
            let target = if on {
                member.replacements.push((base.key, id, change.target));
                change.target
            } else {
                if change.revert != base.skill {
                    return Err(Fault::Unsupported("replacement revert target"));
                }
                base.skill
            };
            let progress = if change.inherit && previous != target {
                self.inherit_cooldown(owner, previous, target)?
            } else {
                -1.
            };
            emit!(
                self,
                SlotChanged,
                owner,
                base.key,
                target,
                previous,
                change.inherit as u8,
                progress
            );
        }
        Ok(())
    }
    fn enable(&mut self, id: usize, on: bool) -> Result {
        let Some(pos) = self.locate(id) else {
            return Ok(());
        };
        let b = &mut self.w.buffs[pos];
        if b.enabled == on {
            return Ok(());
        }
        b.enabled = on;
        let def = &self.p.effects[b.def - 1];
        let initial = !b.started;
        if on {
            b.started = true;
            self.w.next_modifier += 1;
            b.modifier_order = self.w.next_modifier
        }
        let owner = b.owner;
        emit!(self, Enable, id, on as u8);
        if !on {
            self.stop_observing_tags(id)
        }
        if !def.tags.is_empty() {
            self.tags_changed(owner)?
        }
        if on {
            if initial {
                for &hit in &def.snapshots {
                    let Some(i) = self.locate(id) else {
                        return Ok(());
                    };
                    let b = &self.w.buffs[i];
                    let snapshot = self.take_snapshot(b.ctx, &b.scope.board, hit)?;
                    self.w.buffs[i]
                        .scope
                        .snapshots
                        .push((hit, std::rc::Rc::new(snapshot)))
                }
                self.phase(id, &def.start)?;
                self.pulse(id, 0.)?;
            }
            self.phase(id, &def.enable)?;
        }
        if !def.timeline.is_empty() {
            self.schedule(id, on.then_some(0.))?
        }
        if !def.replacements.is_empty() {
            self.replace_slots(id, on)?
        }
        Ok(())
    }
    fn higher(&self, id: usize, other: usize) -> bool {
        let a = &self.w.buffs[self.locate(id).unwrap()];
        let b = &self.w.buffs[self.locate(other).unwrap()];
        if (a.priority - b.priority).abs() > EPS {
            return a.priority > b.priority;
        }
        let remaining = |v: f64| if v < 0. { f64::INFINITY } else { v };
        if (remaining(a.remaining) - remaining(b.remaining)).abs() > EPS {
            return remaining(a.remaining) > remaining(b.remaining);
        }
        a.id < b.id
    }
    fn priorities(&mut self, owner: usize, def: usize) -> Result {
        let mode = self.p.effects[def - 1].stack;
        let mut all = self.buff_group(owner, def);
        if all.is_empty() {
            return Ok(());
        }
        let max = if mode == Stack::HighPriority {
            1
        } else {
            self.w.buffs[self.locate(all[0]).unwrap()].limit
        };
        all.sort_by(|a, b| {
            if a == b {
                std::cmp::Ordering::Equal
            } else if self.higher(*a, *b) {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            }
        });
        for (i, id) in all.into_iter().enumerate() {
            self.enable(id, i < max)?
        }
        Ok(())
    }
    pub fn ignite(&mut self, c: Context, from: usize, to: usize, signal: usize) -> Result<bool> {
        let ids = self
            .w
            .buffs
            .iter()
            .filter(|b| {
                b.owner == to
                    && b.registered
                    && !b.dead
                    && self.p.effects[b.def - 1]
                        .ignite
                        .iter()
                        .any(|response| response.signal == signal)
            })
            .map(|b| b.id)
            .collect::<Vec<_>>();
        let mut triggered = false;
        for id in ids {
            let Some(i) = self.locate(id) else { continue };
            let b = &mut self.w.buffs[i];
            let ctx = Context {
                owner: to,
                input: from,
                cast: if c.cast != 0 { c.cast } else { b.ctx.cast },
                producer: id as i32,
                skill: 0,
                ..b.ctx
            };
            let mut scope = Scope {
                board: b.scope.board.clone(),
                ..Scope::default()
            };
            let mut finish = false;
            for response in self.p.effects[b.def - 1]
                .ignite
                .iter()
                .filter(|r| r.signal == signal)
            {
                if self.locate(id).is_none() {
                    break;
                }
                for &pc in &response.entries {
                    self.execute(ctx, &mut scope, pc)?;
                }
                triggered = true;
                finish |= response.end;
            }
            if let Some(ix) = self.locate(id) {
                self.w.buffs[ix].scope.board = scope.board;
                if finish {
                    self.remove_batch(&[id], usize::MAX, Reason::ignite, from, c.cast)?;
                }
            }
        }
        Ok(triggered)
    }
    // 限量结束普通 Buff 计实例，强化型 Buff 计层。同步消费回调可能移除同批次内的下一个实例。
    pub fn remove_batch(
        &mut self,
        ids: &[usize],
        limit: usize,
        reason: usize,
        from: usize,
        cast: usize,
    ) -> Result {
        let mut count = 0;
        for &id in ids {
            let Some(i) = self.locate(id) else { continue };
            let b = &self.w.buffs[i];
            if b.finishing {
                continue;
            }
            let (owner, def, layers) = (b.owner, b.def, b.layers);
            let enhance = matches!(
                self.p.effects[def - 1].stack,
                Stack::Enhance | Stack::EnhanceAndRefresh | Stack::EnhanceAndOverwriteDuration
            );
            if limit == 0 || (!enhance && count >= limit) {
                break;
            }
            let removed = if enhance { layers.min(limit) } else { layers };
            if removed == layers {
                self.finish(id, reason)?;
                count += 1
            } else {
                self.w.buffs[i].layers -= removed;
                self.w.next_modifier += 1;
                self.w.buffs[i].modifier_order = self.w.next_modifier
            }
            if (limit == usize::MAX || enhance) && matches!(reason, Reason::early | Reason::ignite)
            {
                emit!(self, Consumed, id, from, cast, removed);
                let payload = Payload {
                    effect: def,
                    source: from,
                    target: owner,
                    cast,
                    layers: removed,
                    ..Payload::default()
                };
                self.dispatch(from, Signal::buffConsumed, payload)?;
            }
            if removed < layers {
                if self.locate(id).is_some() {
                    emit!(self, Layer, id, layers - removed, 0, cast, 0, layers);
                    self.phase(id, &self.p.effects[def - 1].enhanced)?;
                    if let Some(j) = self.locate(id) {
                        self.effects(j, None);
                        emit!(self, Changed, id, layers - removed)
                    }
                }
            }
        }
        Ok(())
    }
    pub fn close_links(&mut self, scope: &mut Scope, interval: usize) -> Result {
        self.release_tags(scope, interval, None)?;
        let mut i = 0;
        while i < scope.links.len() {
            if scope.links[i].0 == interval || interval == 0 {
                let (_, id, pc) = scope.links.remove(i);
                if scope.successor != 0 {
                    let key = self.p.skills[self.p.inputs[scope.successor - 1].skill - 1].id;
                    if let Op::Apply { ref successors, .. } = self.p.code[pc - 1].op {
                        if successors.contains(&key) {
                            if let Some(pos) = self.locate(id) {
                                self.w.buffs[pos].lifetime_cast = scope.successor
                            }
                            continue;
                        }
                    }
                }
                self.finish(id, Reason::other)?;
            } else {
                i += 1
            }
        }
        Ok(())
    }
    pub fn finish(&mut self, id: usize, reason: usize) -> Result {
        let Some(ix) = self.locate(id) else {
            return Ok(());
        };
        let b = &mut self.w.buffs[ix];
        if b.finishing {
            return Ok(());
        }
        b.finishing = true;
        let (def, owner, layers) = (b.def, b.owner, b.layers);
        let info = &self.p.effects[def - 1];
        if !info.timeline.is_empty() {
            self.schedule(id, None)?
        }
        if !info.replacements.is_empty() {
            self.replace_slots(id, false)?
        }
        self.phase(id, &info.finish)?;
        self.stop_observing_tags(id);
        let Some(ix) = self.locate(id) else {
            return Ok(());
        };
        let mut scope = std::mem::take(&mut self.w.buffs[ix].scope);
        for (_, clock) in scope.clocks.drain(..) {
            self.stop_clock(clock)
        }
        self.close_links(&mut scope, 0)?;
        let children: Vec<_> = self
            .w
            .buffs
            .iter()
            .filter(|b| !b.dead && b.parent == id)
            .map(|b| b.id)
            .collect();
        for c in children {
            self.finish(c, Reason::other)?
        }
        if let Some(ix) = self.locate(id) {
            self.w.buffs[ix].dead = true;
            self.w.buffs[ix].enabled = false
        }
        if !info.tags.is_empty() {
            self.tags_changed(owner)?
        }
        if matches!(
            info.stack,
            Stack::HighPriority | Stack::HighPriorityWithMaxStack
        ) {
            self.priorities(owner, def)?
        }
        emit!(self, Remove, id, layers, reason, 0);
        let payload = Payload {
            effect: def,
            source: owner,
            target: owner,
            layers,
            ..Payload::default()
        };
        self.dispatch(owner, Signal::finishedBuff, payload)?;
        if matches!(reason, Reason::early | Reason::ignite) {
            self.dispatch(owner, Signal::buffEndsEarly, payload)?
        }
        Ok(())
    }
    pub fn release_buffs(&mut self, owner: usize) -> Result {
        for b in self
            .w
            .buffs
            .iter_mut()
            .filter(|b| b.owner == owner && !b.dead)
        {
            emit!(self, Remove, b.id, b.layers, Reason::other, 1);
            b.dead = true
        }
        self.recycle(owner);
        Ok(())
    }
    pub fn recycle(&mut self, owner: usize) {
        self.w.buffs.retain(|b| !b.dead || b.owner != owner)
    }
    pub fn tick_buffs(&mut self, who: usize) -> Result {
        let dt = DT * self.global_scale();
        let mut i = 0;
        while i < self.w.buffs.len() {
            let b = &self.w.buffs[i];
            i += 1;
            if b.owner != who || b.dead || !b.registered {
                continue;
            }
            let id = b.id;
            let pulse = b.count != 0 && b.enabled && b.interval > EPS;
            let scheduled = b.timeline.is_some();
            let ix = if pulse || scheduled {
                if pulse {
                    self.pulse(id, dt)?
                }
                if scheduled {
                    self.schedule(id, Some(dt))?
                }
                let Some(ix) = self.locate(id) else { continue };
                ix
            } else {
                i - 1
            };
            let b = &mut self.w.buffs[ix];
            if b.remaining >= 0. {
                b.remaining -= dt;
                if b.remaining <= EPS {
                    self.finish(id, Reason::lifetime)?
                }
            }
        }
        Ok(())
    }
    pub fn grant(
        &mut self,
        c: Context,
        owner: usize,
        def: usize,
        board: Board,
        info: GrantInfo,
    ) -> Result<usize> {
        let GrantInfo {
            parent,
            icon,
            physical,
            global,
        } = info;
        let payload = Payload {
            effect: def,
            source: c.source,
            cast: c.cast,
            target: owner,
            ..Payload::default()
        };
        if owner <= self.p.actors.len() {
            self.dispatch(c.source, Signal::beforeOutputBuff, payload)?;
            self.dispatch(owner, Signal::beforeAddedBuff, payload)?
        }
        let d = &self.p.effects[def - 1];
        let members = self.buff_group(owner, def);
        let duration = board.read(d.duration);
        let limit = board.read(d.max).max(0.) as usize;
        let mut reused = 0;
        let mut replace = 0;
        if !members.is_empty() {
            let id = members[0];
            match d.stack {
                Stack::Unique => return Ok(0),
                Stack::Stack if limit > 0 && members.len() >= limit => {
                    let mut lowest = id;
                    for &other in &members[1..] {
                        if self.higher(lowest, other) {
                            lowest = other
                        }
                    }
                    replace = lowest;
                }
                Stack::Stack
                | Stack::Unlimited
                | Stack::HighPriority
                | Stack::HighPriorityWithMaxStack => {}
                Stack::Modify | Stack::TimedGrowingEnhance => {
                    return Err(Fault::Unsupported("buff stack mode"))
                }
                _ => {
                    let ix = self.locate(id).unwrap();
                    let b = &mut self.w.buffs[ix];
                    match d.stack {
                        Stack::Refresh | Stack::EnhanceAndRefresh => {
                            if b.remaining >= 0. && (duration < 0. || duration > b.remaining + EPS)
                            {
                                b.remaining = duration
                            }
                        }
                        Stack::Extend => b.remaining += duration,
                        Stack::OverwriteDuration | Stack::EnhanceAndOverwriteDuration => {
                            b.remaining = duration
                        }
                        _ => {}
                    }
                    if matches!(
                        d.stack,
                        Stack::Enhance
                            | Stack::EnhanceAndRefresh
                            | Stack::EnhanceAndOverwriteDuration
                    ) && (b.limit == 0 || b.layers < b.limit)
                    {
                        b.layers += 1;
                        self.w.next_modifier += 1;
                        b.modifier_order = self.w.next_modifier;
                        emit!(self, Layer, id, b.layers, c.source, c.cast, c.producer);
                        let layers = b.layers;
                        self.phase(id, &d.enhanced)?;
                        if let Some(ix) = self.locate(id) {
                            if !d.modifiers.is_empty() || !d.damage.is_empty() {
                                self.effects(ix, None);
                                emit!(self, Changed, id, layers)
                            }
                        }
                    }
                    reused = id;
                }
            }
        }
        let id = if reused != 0 {
            reused
        } else {
            if d.stack == Stack::TimedGrowingEnhance {
                return Err(Fault::Unsupported("timed growing enhance"));
            }
            self.w.next_buff += 1;
            let id = self.w.next_buff;
            let serial = self.w.buff_number(owner);
            let interval = board.read(d.interval);
            let triggers = board.read(d.count);
            if triggers != (triggers as i32) as f64 {
                return Err(Fault::Unsupported("buff trigger count"));
            }
            let count = triggers as i32;
            let priority = board.read(d.priority);
            let shields = d.shields.iter().map(|value| board.read(*value)).collect();
            let mods: Vec<_> = d.modifiers.iter().map(|m| board.read(m.value)).collect();
            emit!(
                self, Buff, id, owner, serial, def, c.source, c.cast, c.origin, c.producer,
                physical, global
            );
            if owner <= self.p.actors.len() {
                for (j, &v) in mods.iter().enumerate() {
                    emit!(self, PriorEffect, id, j, v)
                }
            }
            if replace != 0 {
                self.finish(replace, Reason::other)?
            }
            self.w.buffs.push(Buff {
                modifier_order: 0,
                timeline: None,
                global,
                affix: 0,
                lifetime_cast: 0,
                id,
                owner,
                def,
                ctx: Context { input: owner, ..c },
                scope: Scope {
                    board,
                    ..Scope::default()
                },
                remaining: duration,
                next: if d.wait { interval } else { 0. },
                interval,
                limit,
                count,
                layers: 1,
                priority,
                enabled: false,
                registered: false,
                started: false,
                finishing: false,
                dead: false,
                parent,
                shields,
                mods,
                types: Vec::new(),
            });
            if matches!(
                d.stack,
                Stack::HighPriority | Stack::HighPriorityWithMaxStack
            ) {
                self.priorities(owner, def)?
            } else {
                self.enable(id, true)?
            }
            // Start/Enable 返回后才进入容器。启动期间申请的子 Buff 先于父实例参与 Tick。
            if let Some(pos) = self.locate(id) {
                self.w.buffs[pos].registered = true;
                self.w.buffs[pos..].rotate_left(1);
            }
            id
        };
        self.phase_with_input(id, &d.after, Some(c.source))?;
        // 同堆叠组的 Start 回调可能当场替换了自身。原应用仍完成并发布 enabled=false。
        let Some(pos) = self.w.buffs.iter().position(|b| b.id == id) else {
            return Ok(0);
        };
        let current = &self.w.buffs[pos];
        if matches!(
            d.stack,
            Stack::Enhance | Stack::EnhanceAndRefresh | Stack::EnhanceAndOverwriteDuration
        ) {
            emit!(self, Attempt, id, current.layers, 1, c.cast)
        }
        if owner <= self.p.actors.len() {
            self.effects(pos, None);
            let current = &self.w.buffs[pos];
            let display = current
                .scope
                .board
                .lookup(self.p.count_key)
                .map_or(0., |cell| cell.number);
            emit!(
                self,
                Apply,
                id,
                current.layers,
                current.enabled as u8,
                (current.remaining >= 0.) as u8,
                c.source,
                c.cast,
                c.producer,
                icon,
                physical,
                global,
                c.origin,
                display
            );
            self.dispatch(owner, Signal::addedBuff, payload)?;
            self.dispatch(c.source, Signal::outputBuff, payload)?;
        }
        Ok(id)
    }
}
