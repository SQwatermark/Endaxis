use super::*;

// 同一干员的同名技能共享一条冷却。只为尚未就绪的计时器保留可变状态，
// 目录顺序决定了它和同帧技能动作的执行顺序。
impl Engine<'_> {
    pub fn reserve_cooldown(&mut self, c: Context) {
        if c.owner > self.p.actors.len() {
            return;
        }
        let k = &self.p.skills[c.skill - 1];
        let Some(def) = self.p.actors[c.owner - 1]
            .catalog
            .iter()
            .find(|d| d.skill == k.id)
        else {
            return;
        };
        if let Some(timer) = self
            .w
            .cooldowns
            .iter_mut()
            .find(|t| t.owner == c.owner && t.skill == k.id)
        {
            timer.start = self.w.frame;
            emit!(self, Cooldown, c.cast, timer.frames, 0)
        } else if def.period > EPS {
            self.set_timer(c.owner, def, def.period, def.period, self.w.frame);
            emit!(self, Cooldown, c.cast, def.period, 1)
        }
    }
    fn set_timer(
        &mut self,
        owner: usize,
        def: &SkillBinding,
        period: f64,
        frames: f64,
        start: i32,
    ) {
        let skill = def.skill;
        self.w
            .cooldowns
            .retain(|v| v.owner != owner || v.skill != skill);
        if frames <= EPS {
            return;
        }
        let order = def.order;
        let pos = self
            .w
            .cooldowns
            .partition_point(|a| (a.owner, a.order) < (owner, order));
        self.w.cooldowns.insert(
            pos,
            Cooldown {
                owner,
                skill,
                order,
                period,
                frames,
                start,
            },
        );
    }
    pub fn advance_cooldowns(&mut self, owner: usize, elapsed: f64, from: usize, to: usize) {
        let mut j = 0;
        while j < self.w.cooldowns.len() {
            let timer = &mut self.w.cooldowns[j];
            if timer.owner == owner
                && timer.start != self.w.frame
                && timer.order > from
                && timer.order <= to
            {
                timer.frames -= elapsed;
                if timer.frames <= EPS {
                    emit!(self, Ready, owner, timer.skill);
                    self.w.cooldowns.remove(j);
                    continue;
                }
            }
            j += 1;
        }
    }
    pub fn inherit_cooldown(
        &mut self,
        owner: usize,
        previous: usize,
        target: usize,
    ) -> Result<f64> {
        let entries = &self.p.actors[owner - 1].catalog;
        let from = entries.iter().find(|v| v.skill == previous);
        let to = entries.iter().find(|v| v.skill == target);
        if from.is_none() && to.is_none() {
            return Ok(-1.);
        }
        let (Some(_), Some(def)) = (from, to) else {
            return Err(Fault::Unsupported(
                "cooldown inheritance between unbound slots",
            ));
        };
        let progress = self
            .w
            .cooldowns
            .iter()
            .find(|q| q.owner == owner && q.skill == previous)
            .map_or(1., |q| (1. - q.frames / q.period).clamp(0., 1.));
        if def.period >= 0. {
            let running = self
                .w
                .cooldowns
                .iter()
                .find(|v| v.owner == owner && v.skill == target);
            let (period, start) = running.map_or((def.period, i32::MIN), |t| (t.period, t.start));
            self.set_timer(owner, def, period, period * (1. - progress), start);
        }
        Ok(progress)
    }
    pub fn adjust_cooldown(&mut self, owner: usize, c: Context, s: &Scope, pc: usize) -> Result {
        let Op::AdjustCooldown {
            skill,
            by_type,
            ratio,
            value,
            reduce,
            ..
        } = self.p.code[pc - 1].op
        else {
            unreachable!()
        };
        let Some(actor) = owner.checked_sub(1).and_then(|i| self.p.actors.get(i)) else {
            return Err(Fault::Unsupported("cooldown on non-operator"));
        };
        let n = self.w.read(c, &s.board, value) * if ratio { 1. } else { 30. };
        if n < 0. || !n.is_finite() {
            return Err(Fault::Unsupported("invalid adjustment"));
        }
        for def in &actor.catalog {
            let selected = if by_type {
                def.native == skill
            } else {
                def.skill == skill || def.aliases.contains(&skill)
            };
            if !selected || def.period < 0. {
                continue;
            }
            let active = self
                .w
                .cooldowns
                .iter()
                .find(|t| t.owner == owner && t.skill == def.skill);
            if reduce && active.is_none() {
                continue;
            }
            let (remaining, period, start) = active.map_or((0., def.period, i32::MIN), |q| {
                (q.frames, q.period, q.start)
            });
            let amount = if ratio { period * n } else { n };
            let frames = if reduce {
                (remaining - amount).max(0.)
            } else {
                amount
            };
            let duration = if frames > period + EPS {
                frames
            } else {
                period
            };
            self.set_timer(owner, def, duration, frames, start);
            emit!(
                self,
                CooldownSet,
                owner,
                def.skill,
                reduce as u8,
                ratio as u8,
                n,
                frames,
                (frames <= EPS) as u8
            );
        }
        Ok(())
    }
}
