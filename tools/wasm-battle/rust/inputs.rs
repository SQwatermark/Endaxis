use super::*;

/// 施放身份和程序索引永不随拖动改变。只有固定输入和连续组首个启用的成员进入排程。
#[derive(Clone, Copy)]
struct Anchor {
    input: usize,
    group: Option<usize>,
}

#[derive(Clone, Default)]
pub struct Schedule {
    pub frames: Vec<i32>,
    anchors: Vec<Anchor>,
    cursor: usize,
}

impl Schedule {
    pub fn new(p: &Program) -> Self {
        let mut members = vec![None; p.inputs.len()];
        for (group, chain) in p.groups.iter().enumerate() {
            for &cast in &chain.casts {
                members[cast - 1] = Some(group);
            }
        }
        let anchors = members
            .into_iter()
            .enumerate()
            .filter_map(|(input, group)| {
                if group.is_some_and(|i| p.groups[i].casts[0] != input + 1) {
                    return None;
                }
                Some(Anchor { input, group })
            })
            .collect();
        Self {
            frames: p.inputs.iter().map(|input| input.frame).collect(),
            anchors,
            cursor: 0,
        }
    }

    pub fn next_input(&self) -> Option<usize> {
        self.anchors.get(self.cursor).map(|entry| entry.input)
    }

    fn due(&mut self, frame: i32) -> Option<Anchor> {
        let anchor = *self.anchors.get(self.cursor)?;
        if self.frames[anchor.input] > frame {
            return None;
        }
        self.cursor += 1;
        Some(anchor)
    }

    /// 只有未提交的锚点可移动，组内后续成员的实际提交时机由接续条件决定。
    pub fn retime(&mut self, p: &Program, input: usize, frame: i32) -> bool {
        let pending = &mut self.anchors[self.cursor..];
        let Some(anchor) = pending.iter().find(|a| a.input == input) else {
            return false;
        };
        if let Some(group) = anchor.group {
            for &cast in &p.groups[group].casts {
                self.frames[cast - 1] = frame;
            }
        } else {
            self.frames[input] = frame;
        }
        pending.sort_unstable_by_key(|a| (self.frames[a.input], p.inputs[a.input].order, a.input));
        true
    }
}

#[derive(Clone, Default)]
pub struct Group {
    next: usize,
    stopped: bool,
}

#[derive(Clone)]
pub struct Block {
    cast: usize,
    began: i32,
    duration: f64,
    passed: f64,
}

impl Engine<'_> {
    pub fn begin_boundary(&mut self, run: &mut Cast, finished: bool) {
        let c = run.ctx;
        let k = &self.p.skills[c.skill - 1];
        if c.cast == 0 || c.cast > self.p.inputs.len() || k.block <= 0. {
            return;
        }
        if k.active_boundary {
            self.publish_boundary(run, finished);
        } else if self.w.casts[c.cast - 1].boundary.is_none() {
            self.w.members[c.owner - 1].ability.boundaries.push(Block {
                cast: c.cast,
                began: self.w.frame,
                duration: k.block,
                passed: 0.,
            });
        }
    }

    pub fn advance_boundaries(&mut self, owner: usize, delta: f64) {
        if delta <= 0. {
            return;
        }
        let items = &mut self.w.members[owner - 1].ability.boundaries;
        let mut index = 0;
        while index < items.len() {
            let block = &mut items[index];
            if block.began < self.w.frame {
                block.passed += delta
            }
            if block.passed + 1e-5 < block.duration {
                index += 1;
                continue;
            }
            let block = items.remove(index);
            self.w.casts[block.cast - 1].boundary = Some(self.w.frame);
            self.log.record(
                self.w.frame,
                Event::Boundary {
                    cast: block.cast,
                    duration: block.duration,
                },
            );
        }
    }

    pub fn publish_boundary(&mut self, run: &mut Cast, finished: bool) {
        let c = run.ctx;
        let k = &self.p.skills[c.skill - 1];
        if run.boundary
            || c.cast == 0
            || c.cast > self.p.inputs.len()
            || !k.active_boundary
            || self.w.casts[c.cast - 1].boundary.is_some()
            || c.owner > self.p.actors.len()
        {
            return;
        }
        let basic_only = k.category != Category::basicAttack && k.follow == 0;
        let mut duration = run.scope.local_frame.round_ties_even();
        if finished {
            if k.category == Category::basicAttack && k.follow == 0 {
                return;
            }
        } else {
            let attack = self.basic_route(c.owner, Some(c.cast));
            let valid = |id: usize| {
                if k.follow != 0 && id != k.follow {
                    return false;
                }
                let Some(def) = self.native_binding(c.owner, id) else {
                    return false;
                };
                if basic_only {
                    return def.category == Category::basicAttack && def.skill == attack;
                }
                def.skill == attack
                    || self.skill_slot(c.owner, def.skill).is_some_and(|v| {
                        v.routed && self.current_slot(c.owner, v.key) == Some(def.skill)
                    })
            };
            let candidates = std::mem::take(&mut run.scope.boundary_candidates);
            if candidates.iter().copied().any(valid) {
                duration = run.scope.boundary_frame;
            } else if !run.scope.allowed.iter().any(|&(_, id)| valid(id)) {
                if self.can_interrupt(run) != Some(true) || (k.follow != 0 && !valid(k.follow)) {
                    return;
                }
                if basic_only
                    && self
                        .skill_binding(c.owner, attack)
                        .is_none_or(|d| d.category != Category::basicAttack)
                {
                    return;
                }
            }
        }
        if let Some(p) = &self.w.members[c.owner - 1].ability.plunge {
            if p.cast == c.cast {
                duration = (self.w.frame - p.input_frame) as f64
            }
        }
        run.boundary = true;
        self.w.casts[c.cast - 1].boundary = Some(self.w.frame);
        self.log.record(
            self.w.frame,
            Event::Boundary {
                cast: c.cast,
                duration,
            },
        );
    }

    // 前一段开始、到达可操作帧或被闪避打断，最早都在下一全局帧放行接续。
    fn can_continue(&self, previous: usize) -> bool {
        let input = &self.p.inputs[previous - 1];
        let record = &self.w.casts[previous - 1];
        let frame = self.w.frame;
        if record.began.is_none_or(|start| start >= frame) {
            return false;
        }
        let center = &self.w.members[input.actor - 1].center;
        if self.p.skill_rules.dash.is_some() && center.attack_transition_blocked() {
            return false;
        }
        self.p.skills[input.skill - 1].block == 0.
            || record.boundary.is_some_and(|v| v < frame)
            || record.dashed.is_some_and(|v| v < frame)
    }

    pub fn skill_context(&self, actor: usize, skill: usize, cast: usize) -> Context {
        let k = &self.p.skills[skill - 1];
        let input = if k.default_owner {
            actor
        } else if k.default_enemy {
            self.w.main_enemy()
        } else {
            NONE
        };
        Context {
            cast,
            skill,
            input,
            ..Context::actor(actor)
        }
    }

    fn process_input(&mut self, cast: usize) -> Result<bool> {
        let input = &self.p.inputs[cast - 1];
        let owner = input.actor;
        if input.automatic || input.by_skill {
            self.change_control(owner, cast, input.by_skill)?
        }
        let c = self.skill_context(owner, input.skill, cast);
        self.diagnose_input(c, input.action);
        if input.plunge {
            if !self.start_plunge(c)? {
                return Ok(false);
            }
            self.log.record(self.w.frame, Event::PlungeStarted { cast });
            return Ok(true);
        }
        if self
            .w
            .skills
            .iter()
            .any(|r| r.ctx.owner == owner && r.ctx.cast == cast)
        {
            return Ok(false);
        }
        let category = self.p.skills[c.skill - 1].category;
        self.prepare_operator_identity(cast, owner, 0);
        let pending = if input.action == Category::comboSkill && category == Category::comboSkill {
            self.combo_start(c)?
        } else {
            None
        };
        self.start_operator_skill(
            c,
            skills::CastRequest::Immediate(pending.as_ref().map(|v| &v.window)),
        )?;
        if let Some(selection) = pending {
            self.combo_end(c, selection);
        }
        Ok(true)
    }

    fn stop_group(&mut self, index: usize, by: usize) {
        let state = &mut self.w.groups[index];
        state.stopped = true;
        let group = &self.p.groups[index];
        if let Some(&next) = group.casts.get(state.next) {
            self.log.record(
                self.w.frame,
                Event::GroupBlocked {
                    anchor: group.anchor,
                    cast: next,
                    previous: group.casts[state.next - 1],
                    interrupted_by: by,
                },
            );
        }
    }

    // 固定输入及所有已有连续组先统一取就绪快照，再按声明次序开始本帧施放。
    pub fn submit(&mut self) -> Result {
        self.apply_dashes()?;
        let frame = self.w.frame;
        let mut ready = Vec::new();
        while let Some(Anchor { input, group }) = self.w.schedule.due(frame) {
            ready.push((
                self.w.schedule.frames[input],
                self.p.inputs[input].order,
                input + 1,
                group,
                false,
            ));
        }
        for (index, state) in self.w.groups.iter().enumerate() {
            let group = &self.p.groups[index];
            if state.stopped || state.next == 0 || state.next >= group.casts.len() {
                continue;
            }
            if self.can_continue(group.casts[state.next - 1]) {
                let cast = group.casts[state.next];
                ready.push((
                    frame,
                    self.p.inputs[cast - 1].order,
                    cast,
                    Some(index),
                    true,
                ));
            }
        }
        ready.sort_by_key(|r| (r.0, r.1));
        for (scheduled, _, cast, own, deferred) in ready {
            if deferred && own.is_some_and(|i| self.w.groups[i].stopped) {
                continue;
            }
            let accepted = self.process_input(cast)?;
            self.log.record(
                self.w.frame,
                Event::Input {
                    cast,
                    accepted,
                    scheduled,
                },
            );
            if let Some(index) = own {
                self.w.groups[index].next += 1;
                if !accepted {
                    self.stop_group(index, 0)
                }
            }
            if accepted && !deferred {
                let actor = self.p.inputs[cast - 1].actor;
                for (index, group) in self.p.groups.iter().enumerate() {
                    let state = &self.w.groups[index];
                    if Some(index) != own
                        && !state.stopped
                        && state.next > 0
                        && state.next < group.casts.len()
                        && self.p.inputs[group.casts[state.next - 1] - 1].actor == actor
                    {
                        self.stop_group(index, cast);
                    }
                }
            }
        }
        Ok(())
    }
}
