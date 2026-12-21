use super::*;

impl Engine<'_> {
    pub fn combo_event(&mut self, signal: usize, payload: Payload) -> Result {
        for (idx, sub) in self.p.combos.iter().enumerate() {
            if sub.event != signal {
                continue;
            }
            if self
                .w
                .cooldowns
                .iter()
                .any(|t| t.owner == sub.owner && t.skill == sub.skill)
            {
                continue;
            }
            // 同一次注册可由条件动作中新加的 Buff 再次触发。每轮重新创建动作执行状态。
            let input = if sub.input_source {
                payload.source
            } else {
                payload.target
            };
            let c = Context {
                input,
                origin: sub.origin,
                ..Context::actor(sub.owner)
            };
            let mut s = Scope {
                board: std::mem::take(&mut self.w.combo_boards[idx]),
                payload,
                ..Scope::default()
            };
            let trigger = match sub.trigger {
                0 => NONE,
                1 => payload.source,
                _ => payload.target,
            };
            if trigger != NONE {
                s.group(self.p.trigger_key, vec![trigger])
            }
            let ok = self.execute(c, &mut s, sub.entry)?;
            self.w.combo_boards[idx] = s.board;
            if !ok {
                continue;
            }
            let assign = sub.capture.then(|| self.w.combo_boards[idx].clone());
            let seq = self.w.window_serial;
            self.w.window_serial += 1;
            let index =
                if let Some(index) = self.w.pending.iter().position(|q| q.owner == sub.owner) {
                    index
                } else {
                    self.w.pending.push(Candidates {
                        owner: sub.owner,
                        opened: self.w.frame,
                        windows: Vec::new(),
                    });
                    self.w.pending.len() - 1
                };
            let q = &mut self.w.pending[index];
            if q.windows.is_empty() {
                q.opened = self.w.frame
            }
            q.windows.push(Window {
                seq,
                skill: sub.skill,
                frames: self.p.combo_duration,
                input,
                trigger,
                assign,
            });
            emit!(
                self,
                ComboOpened,
                sub.owner,
                seq,
                sub.skill,
                self.p.combo_duration
            );
        }
        Ok(())
    }
    pub fn tick_windows(&mut self) {
        if self.w.pending.is_empty() {
            return;
        }
        let frames = (DT * self.global_scale()) * 30.;
        // 过期事件按干员首次开窗顺序分组，同组内保留原始候选顺序。
        for q in &mut self.w.pending {
            for window in &mut q.windows {
                window.frames -= frames;
                if window.frames < 0. {
                    emit!(self, ComboExpired, q.owner, window.seq, window.skill)
                }
            }
            q.windows.retain(|v| v.frames >= 0.);
        }
    }
    // 排轴中的强制施放会报告队首不符，仍然只消费该干员自己的候选。
    pub fn combo_start(&mut self, c: Context) -> Option<Window> {
        let skill = self.p.skills[c.skill - 1].id;
        let first = self
            .w
            .pending
            .iter()
            .filter(|q| !q.windows.is_empty())
            .min_by_key(|q| (q.opened, q.owner));
        let expected = first.map_or(0, |q| q.owner);
        let expected_key = first.and_then(|q| q.windows.last()).map_or(0, |v| v.skill);
        let picked = self
            .w
            .pending
            .iter()
            .find(|q| q.owner == c.owner)
            .and_then(|q| q.windows.last())
            .filter(|w| w.skill == skill);
        if expected != c.owner || picked.is_none() {
            emit!(self, ComboMissing, c.cast, expected, expected_key);
        }
        picked.cloned()
    }
    pub fn combo_end(&mut self, c: Context, seq: usize) {
        if let Some(q) = self.w.pending.iter_mut().find(|q| q.owner == c.owner) {
            q.windows.clear()
        }
        emit!(
            self,
            ComboConsumed,
            c.owner,
            seq,
            self.p.skills[c.skill - 1].id
        );
    }
}
