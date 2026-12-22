//! 订阅中只持有程序号和游戏对象身份。同次派发按阶段取快照，调用前检查监听宿主是否仍在。
use super::*;

#[derive(Clone)]
pub struct Passive {
    ctx: Context,
    order: usize,
    scope: Scope,
}

enum Listener {
    Passive(usize, usize),
    Buff(usize, usize),
    Affix(usize),
    Semantic(usize),
}
impl Engine<'_> {
    pub fn keep_passive(&mut self, ctx: Context, scope: Scope) {
        if self.trace.is_some() {
            let entries = self
                .passive_hooks(ctx.owner)
                .iter()
                .filter(|hook| hook.origin == ctx.origin)
                .map(|hook| hook.pc);
            self.trace_sequence_resets(ctx, &scope, entries);
        }
        let order = self.next_registration();
        self.w.passives.push(Passive { ctx, order, scope });
    }

    pub fn release_passives(&mut self, owner: usize) -> Result {
        while let Some(i) = self.w.passives.iter().position(|p| p.ctx.owner == owner) {
            let mut p = self.w.passives.remove(i);
            self.close_scope(&mut p.scope, owner)?;
        }
        Ok(())
    }

    fn passive_hooks(&self, who: usize) -> &[Hook] {
        if let Some(actor) = self.p.actors.get(who.wrapping_sub(1)) {
            return &actor.hooks;
        }
        if let Some(obj) = self.w.object(who).filter(|o| o.def != 0) {
            return &self.p.summons[obj.def - 1].hooks;
        }
        &[]
    }

    pub fn listens(&self, who: usize, event: usize) -> bool {
        self.listens_semantic(who, event)
            || (party::affix_event(event) && self.w.affixes.iter().any(|a| a.owner == who))
            || self.p.combos.iter().any(|v| v.event == event)
            || self.passive_hooks(who).iter().any(|h| h.event == event)
            || self.w.buffs.owned_by(who).any(|b| {
                b.hook_order != 0
                    && !b.dead
                    && self.p.effects[b.def - 1]
                        .hooks
                        .iter()
                        .any(|h| h.event == event)
            })
    }
    pub fn dispatch(&mut self, who: usize, event: usize, mut payload: Payload) -> Result {
        let previous = self
            .trace
            .as_ref()
            .map(|trace| trace.borrow_mut().enter_event());
        payload.signal = event;
        let mut queue = Vec::new();
        for (priority, order, id) in self.semantic_queue(who, event, false) {
            queue.push((priority, order, Listener::Semantic(id)));
        }
        if party::affix_event(event) {
            for affix in self.w.affixes.iter().filter(|a| a.owner == who) {
                queue.push((0, affix.order, Listener::Affix(affix.order)));
            }
        }
        for (index, h) in self
            .passive_hooks(who)
            .iter()
            .enumerate()
            .filter(|(_, h)| h.event == event)
        {
            if let Some(p) = self
                .w
                .passives
                .iter()
                .find(|p| p.ctx.owner == who && p.ctx.origin == h.origin)
            {
                queue.push((h.priority, p.order, Listener::Passive(p.order, index)));
            }
        }
        for b in self
            .w
            .buffs
            .owned_by(who)
            .filter(|b| b.hook_order != 0 && !b.dead)
        {
            for (index, h) in self.p.effects[b.def - 1]
                .hooks
                .iter()
                .enumerate()
                .filter(|(_, h)| h.event == event)
            {
                queue.push((h.priority, b.hook_order, Listener::Buff(b.id, index)));
            }
        }
        queue.sort_by_key(|v| (std::cmp::Reverse(v.0), v.1));
        for (_, order, listener) in queue {
            let (h, ctx, board) = match listener {
                Listener::Affix(order) => {
                    self.notify_affix(order, payload)?;
                    continue;
                }
                Listener::Semantic(id) => {
                    self.run_semantic(id, payload)?;
                    continue;
                }
                Listener::Passive(token, index) => {
                    let Some(p) = self.w.passives.iter().find(|p| p.order == token) else {
                        continue;
                    };
                    let h = &self.passive_hooks(who)[index];
                    (h, p.ctx, p.scope.board.clone())
                }
                Listener::Buff(id, index) => {
                    let Some(b) = self
                        .w
                        .buffs
                        .owned_by(who)
                        .find(|b| b.id == id && b.hook_order == order && !b.dead)
                    else {
                        continue;
                    };
                    let h = &self.p.effects[b.def - 1].hooks[index];
                    let ctx = Context {
                        owner: who,
                        skill: 0,
                        producer: Producer::Buff(id),
                        ..b.ctx
                    };
                    (h, ctx, b.scope.board.clone())
                }
            };
            let entry = h.pc;
            let input = if h.input_source {
                payload.source
            } else {
                payload.target
            };
            let ctx = Context { input, ..ctx };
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
                );
            }
            self.instant(ctx, &mut scope, entry)?;
            if let Listener::Passive(token, _) = listener {
                if let Some(p) = self.w.passives.iter_mut().find(|p| p.order == token) {
                    p.scope.board = scope.board;
                }
            }
        }
        for (_, _, id) in self.semantic_queue(who, event, true) {
            self.run_semantic(id, payload)?;
        }
        if who != BATTLE {
            self.combo_event(event, payload)?;
        }
        if let (Some(trace), Some(previous)) = (&self.trace, previous) {
            trace.borrow_mut().leave_event(previous);
        }
        Ok(())
    }
}
