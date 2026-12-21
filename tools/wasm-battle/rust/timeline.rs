use super::*;

// 技能与 Buff 共用区间调度。时钟由宿主推进，区间状态随宿主进入切面。
#[derive(Clone)]
pub struct Timeline {
    pub local: f64,
    stage: Vec<u8>,
    order: Vec<usize>,
}
impl Timeline {
    pub fn new(count: usize) -> Self {
        Self {
            local: 0.,
            stage: vec![0; count],
            order: Vec::new(),
        }
    }
}
pub enum Tick {
    Continue,
    End,
    Interrupted,
}

impl Engine<'_> {
    // 引导使用宿主的缩放时钟。逻辑轮次与每目标间隔均按 float32 计算。
    pub fn tick_channel(
        &mut self,
        c: Context,
        s: &mut Scope,
        state: &mut Channel,
        delta: f64,
    ) -> Result {
        let Op::Channel {
            ref target,
            body,
            each,
            gap,
            per_target,
            max,
            catch_up,
        } = self.p.code[state.pc - 1].op
        else {
            unreachable!()
        };
        let ctx = Context {
            input: state.input,
            ..c
        };
        state.elapsed += delta as f32;
        let gap = gap as f32;
        let previous = state.frame;
        let scan = |world: &mut Self, s: &mut Scope, state: &mut Channel, time: f32| -> Result {
            state.scans += 1;
            for input in world.targets(ctx, s, target) {
                if is_point(input) {
                    continue;
                }
                let prior = state.targets.iter().position(|t| t.0 == input);
                let (_, count, when) = prior.map_or((input, 0, 0.), |i| state.targets[i]);
                if (max >= 0 && count >= max) || (count > 0 && time - when <= per_target as f32) {
                    continue;
                }
                world.execute(Context { input, ..ctx }, s, body)?;
                if s.interrupted {
                    break;
                }
                let entry = (input, count + 1, time);
                if let Some(i) = prior {
                    state.targets[i] = entry
                } else {
                    state.targets.push(entry)
                }
            }
            Ok(())
        };
        if catch_up && !each && gap >= 0.03299 {
            let mut time = state.scans as f32 * gap;
            while state.elapsed >= time {
                scan(self, s, state, time)?;
                if s.interrupted {
                    break;
                }
                time = state.scans as f32 * gap
            }
        } else {
            state.frame = Some(self.w.frame);
            if catch_up {
                let n = previous.map_or(1, |frame| self.w.frame - frame);
                if n > 0 {
                    let step = delta as f32 / n as f32;
                    for remaining in (0..n).rev() {
                        scan(self, s, state, state.elapsed - remaining as f32 * step)?;
                        if s.interrupted {
                            break;
                        }
                    }
                }
            } else if each && previous != state.frame || state.elapsed >= state.scans as f32 * gap {
                scan(self, s, state, state.elapsed)?
            }
        }
        Ok(())
    }
    fn close_interval(
        &mut self,
        ctx: Context,
        scope: &mut Scope,
        t: &mut Timeline,
        seq: &Interval,
        i: usize,
    ) -> Result {
        t.stage[i] = 2;
        scope.channels.retain(|item| item.interval != i + 1);
        scope.waiting.retain(|item| item.0 != i + 1);
        scope.mappings.retain(|item| item.0 != i + 1);
        scope.allowed.retain(|item| item.0 != i + 1);
        if let Some(pos) = scope.hidden.iter().position(|v| *v == i + 1) {
            scope.hidden.remove(pos);
            self.w.presentation = false;
            emit!(self, Presentation, ctx.source, ctx.cast, 0)
        }
        while let Some(pos) = scope.clocks.iter().position(|v| v.0 == i + 1) {
            let (_, id) = scope.clocks.remove(pos);
            self.stop_clock(id)
        }
        while let Some(pos) = scope.overrides.iter().position(|v| v.0 == i + 1) {
            let (_, id, ignore) = scope.overrides.remove(pos);
            self.ignore_global(id, ignore)
        }
        self.close_links(scope, i + 1)?;
        if ctx.skill != 0 {
            emit!(self, Closed, ctx.owner, ctx.cast, ctx.skill, seq.begin)
        }
        Ok(())
    }
    pub fn end_timeline(
        &mut self,
        c: Context,
        scope: &mut Scope,
        t: &mut Timeline,
        actions: &[Interval],
    ) -> Result {
        // 自然结束或打断时只回收真正启动过的区间，顺序和启动相同。
        for j in 0..t.order.len() {
            let i = t.order[j];
            if t.stage[i] == 1 {
                self.close_interval(c, scope, t, &actions[i], i)?
            }
        }
        if c.skill != 0 && c.owner <= self.p.actors.len() {
            let ids: Vec<_> = self
                .w
                .buffs
                .iter()
                .filter(|b| b.lifetime_cast != 0 && b.lifetime_cast == c.cast && !b.dead)
                .map(|b| b.id)
                .collect();
            for id in ids {
                self.finish(id, Reason::other)?
            }
        }
        Ok(())
    }
    pub fn tick_timeline(
        &mut self,
        c: Context,
        scope: &mut Scope,
        t: &mut Timeline,
        actions: &[Interval],
        delta: f64,
    ) -> Result<Tick> {
        // 本轮到期集合以进入 Tick 的帧号为准，跳转影响后续的调度。
        let now = t.local;
        for (i, seq) in actions.iter().enumerate() {
            let starting = t.stage[i] == 0 && now >= seq.begin;
            if starting {
                t.stage[i] = 1;
                t.order.push(i);
                if c.skill != 0 {
                    emit!(self, Opened, c.owner, c.cast, c.skill, seq.begin)
                }
                let prior = std::mem::replace(&mut scope.interval, i + 1);
                self.execute(c, scope, seq.pc)?;
                scope.interval = prior;
                if scope.interrupted {
                    if c.skill == 0 {
                        return Err(Fault::Unsupported("buff interruption"));
                    }
                    t.order.pop();
                    self.end_timeline(c, scope, t, actions)?;
                    emit!(self, Interrupt, c.owner, c.cast, c.skill, 0, 0);
                    self.skill_ended(c, true)?;
                    self.close_interval(c, scope, t, seq, i)?;
                    return Ok(Tick::Interrupted);
                }
            } else if t.stage[i] == 1 {
                let mut channel = 0;
                while channel < scope.channels.len() {
                    if scope.channels[channel].interval == i + 1 {
                        let mut state = scope.channels.remove(channel);
                        let prior = std::mem::replace(&mut scope.interval, i + 1);
                        self.tick_channel(c, scope, &mut state, delta)?;
                        scope.interval = prior;
                        scope.channels.insert(channel, state);
                    }
                    channel += 1;
                }
                // 刚 Execute 后的第一次 Tick 不重试。每个条件只在成立前保留。
                let mut cursor = 0;
                while cursor < scope.waiting.len() {
                    let (interval, pc, skip) = scope.waiting[cursor];
                    if interval != i + 1 {
                        cursor += 1;
                        continue;
                    }
                    if skip {
                        scope.waiting[cursor].2 = false;
                        cursor += 1;
                        continue;
                    }
                    let Op::Jump {
                        destination,
                        ref condition,
                    } = self.p.code[pc - 1].op
                    else {
                        unreachable!()
                    };
                    if self.test(c, scope, pc, 0, condition)? {
                        scope.waiting.remove(cursor);
                        scope.jump = Some(destination);
                        break;
                    }
                    cursor += 1;
                }
            } else {
                continue;
            }
            if let Some(destination) = scope.jump.take() {
                if c.skill == 0 {
                    return Err(Fault::Unsupported("buff jump"));
                }
                let seconds = destination as f32 / 30.;
                if seconds < (t.local / 30.) as f32 - 1e-5 {
                    continue;
                }
                if seconds > (self.p.skills[c.skill - 1].duration / 30.) as f32 + 1e-5 {
                    return Ok(Tick::End);
                }
                t.local = destination as f64;
                // 跳过的区间不再开启，跳转前正在执行的区间按逆序结束。
                for j in (0..t.order.len() - starting as usize).rev() {
                    let active = t.order[j];
                    if t.stage[active] == 1 && actions[active].end <= t.local {
                        self.close_interval(c, scope, t, &actions[active], active)?
                    }
                }
                for (stage, interval) in t.stage.iter_mut().zip(actions) {
                    if *stage == 0 && interval.begin < t.local {
                        *stage = 2
                    }
                }
                emit!(self, Jumped, c.owner, c.cast, c.skill, destination);
                if starting && seq.end <= t.local {
                    self.close_interval(c, scope, t, seq, i)?
                }
            }
            if !starting && t.stage[i] == 1 && now >= seq.end {
                self.close_interval(c, scope, t, seq, i)?
            }
        }
        Ok(Tick::Continue)
    }
}
