use super::*;

impl Engine<'_> {
    pub fn manual_control(&mut self) -> Result {
        let Some(next) = self.p.control.switches.get(self.w.next_control) else {
            return Ok(());
        };
        if next.frame != self.w.frame {
            return Ok(());
        }
        self.w.next_control += 1;
        self.change_control(next.actor, 0, false)
    }
    pub fn tag_query(&self, actor: usize, query: &TagFilter) -> bool {
        actions::matches(&query.tags, query.mode, |key| self.tagged(actor, key))
    }
    // 手动切人发生在资源更新前，技能引起的切人发生在输入判定前。
    // 先完成新旧主控的状态变更，再按队伍顺序通知监听器。
    pub fn change_control(&mut self, next: usize, cast: usize, by_skill: bool) -> Result {
        let old = self.w.main;
        if next == old {
            return Ok(());
        }
        if cast == 0 && self.w.presentation {
            emit!(self, ControlBlocked, if next == 0 { old } else { next })
        }
        let mut changes = [old, next];
        changes.sort_unstable();
        if old != 0 && next != 0 {
            for id in changes {
                if id == old && by_skill {
                    continue;
                }
                let query = if id == old {
                    &self.p.control.leave
                } else {
                    &self.p.control.enter
                };
                if self.tag_query(id, query) {
                    emit!(self, ControlTag, next, id, cast, by_skill as u8)
                }
            }
        }
        self.w.main = next;
        for actor in changes.into_iter().filter(|&v| v != 0) {
            self.w.members[actor - 1].chain = AttackChain::default();
            if actor == next && !self.tag_query(actor, &self.p.control.keep) {
                self.interrupt(actor, 0, true)?
            }
        }
        for actor in changes.into_iter().filter(|&v| v != 0) {
            let signal = if actor == next {
                Signal::ownerSwitchToCenter
            } else {
                Signal::ownerSwitchToGuard
            };
            self.dispatch(
                actor,
                signal,
                Payload {
                    source: actor,
                    target: actor,
                    ..Payload::default()
                },
            )?;
        }
        if cast != 0 {
            emit!(self, Control, cast, by_skill as u8)
        }
        Ok(())
    }
}
