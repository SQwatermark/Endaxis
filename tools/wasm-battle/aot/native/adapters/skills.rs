//! 一次技能调用只带施放者、进度和结束原因。执行时间线之前和之后都直接读写同一份状态。
use super::{skills_ports as port, *};
use crate::battle::skills::{self as execution, Execution, Host, Phase, Preparation, Timing};
use crate::bindings::Instance;
use port::{keys as k, read, skill_runtime as skill};
use timelines::Operation;

pub(super) fn create(h: &Heap) -> R {
    let state = Execution {
        next_input_registration_id: 1.,
        allowed_next_skill_packs: h.collection_new("Map", &[])?,
        basic_attack_mappings: h.collection_new("Map", &[])?,
        target_context: port::create_runtime_target_context_state(h, &[])?,
        attached_buffs: h.collection_new("Map", &[])?,
        operable_boundary_candidate_skill_ids: h.array(Vec::new()),
        ..Default::default()
    };
    Ok(h.alloc(Data::Skill(Box::new(state))))
}

fn update<T>(h: &Heap, state: V, f: impl FnOnce(&mut Execution<V>) -> T) -> T {
    h.write(state, |data| {
        let Data::Skill(state) = data else {
            unreachable!("skill execution")
        };
        f(state)
    })
}

pub(super) fn begin(h: &Heap, state: V, frame: f64, allocate: V) -> R {
    let prepared = update(h, state, |s| s.prepared);
    let get = |access: fn(&Heap, V) -> R| {
        if prepared.is_nullish() {
            Ok(V::U)
        } else {
            access(h, prepared)
        }
    };
    let inherited = get(read::inherited_skill_cast_info)?;
    let cost = if inherited.is_nullish() {
        V::U
    } else {
        read::non_returned_sp_cost(h, inherited)?
    };
    let preparation = Preparation {
        targets: get(read::input_targets)?,
        skip_cost: get(read::skip_apply_cost)? == V::T,
        force_timeline_payment: get(read::force_timeline_payment)? == V::T,
        inherited_cast: inherited,
        non_returned_sp_cost: if cost.is_nullish() { 0. } else { h.num(cost) },
    };
    let ids = update(h, state, |s| {
        s.prepare(frame, preparation);
        s.operable_boundary_candidate_skill_ids
    });
    h.array_resize(ids, 0)?;
    let id = get(read::skill_cast_id)?;
    let id = if id.is_nullish() {
        h.call(allocate, V::U, &[])?
    } else {
        id
    };
    if !id.is_num() || !update(h, state, |s| s.start(id.number())) {
        return Err(h.error("allocated skill cast id must be a positive safe integer"));
    }
    Ok(prepared)
}

fn inspect<T>(h: &Heap, state: V, f: impl FnOnce(&Execution<V>) -> T) -> T {
    h.read(state, |data| {
        let Data::Skill(state) = data else {
            unreachable!("skill execution")
        };
        f(state)
    })
}

fn timing(h: &Heap, owner: V) -> Result<Timing, V> {
    let program = h.fixed(owner, skill::PROGRAM);
    let frames = |value: V| (value != V::U).then(|| h.num(value));
    Ok(Timing {
        duration: frames(read::natural_duration_frames(h, program)?),
        cost: frames(read::cost_frame(h, program)?),
        exclusive: frames(read::exclusive_frame(h, program)?),
        advances_cooldown: h.truth(h.fixed(owner, skill::ADVANCES_COOLDOWN)),
    })
}

pub(super) fn current_cast(
    h: &Heap,
    owner: V,
    check_offset: bool,
) -> Result<Option<execution::CastUpdate>, V> {
    if !h.known_instance(owner, skill::LAYOUT) {
        return Ok(None);
    }
    let frame = if check_offset {
        let offset = read::offset_record_frame(h, h.fixed(owner, skill::PROGRAM))?;
        (offset != V::U).then(|| h.num(offset))
    } else {
        None
    };
    Ok(Some(inspect(h, h.fixed(owner, skill::EXECUTION), |s| {
        execution::CastUpdate::at(s.phase, s.passed_frames, frame)
    })))
}

impl Instance {
    pub(super) fn bind(h: &Heap, owner: V) -> Result<Option<Self>, V> {
        if !h.known_instance(owner, skill::LAYOUT) {
            return Ok(None);
        }
        Ok(Some(Self {
            owner,
            execution: h.fixed(owner, skill::EXECUTION),
            timing: timing(h, owner)?,
            clock: read::clock(h, h.fixed(owner, skill::DEPENDENCIES))?,
            cooldown: h.fixed(owner, skill::COOLDOWN),
        }))
    }
    pub(super) fn status(self, h: &Heap) -> Result<(bool, bool), V> {
        let frame = frames::clock(h, self.clock).frame;
        Ok(inspect(h, self.execution, |s| {
            (
                s.phase == Phase::Casting,
                s.cast_start_frame.0 == Some(frame),
            )
        }))
    }
    // 还没有候选接续、没有已激活的 AllowNext 且未到可打断点时，原逻辑不会发布任何边界。
    // 结束帧以及出现候选的帧必须进入完整的路由判断，消费候选的时刻不能前移。
    pub(super) fn may_reach_boundary(self, h: &Heap) -> Result<bool, V> {
        if self.timing.exclusive.is_none() {
            return Ok(false);
        }
        let (check, at, packs, ids) = inspect(h, self.execution, |s| {
            (
                s.phase != Phase::Casting || s.reached_operable_boundary_frame.0.is_some(),
                s.passed_frames,
                s.allowed_next_skill_packs,
                s.operable_boundary_candidate_skill_ids,
            )
        });
        Ok(check
            || h.collection_len(packs) != 0
            || h.collection_len(ids) != 0
            || self.timing.can_interrupt(
                at,
                read::marked_can_interrupt(h, h.fixed(self.owner, skill::RUNTIME_STATE))? == V::T,
            ))
    }
    pub(super) fn cooling(self, h: &Heap) -> Result<bool, V> {
        Ok(!timers::ready(h, self.cooldown)?)
    }
    pub(super) fn advance(self, h: &Heap, timeline: f64, cooldown: f64) -> R {
        let host = Cast {
            h,
            owner: self.owner,
            execution: self.execution,
            timing: self.timing,
            reason: V::U,
        };
        host.advance(timeline, cooldown)
    }
}

struct Cast<'a> {
    h: &'a Heap,
    owner: V,
    execution: V,
    timing: Timing,
    reason: V,
}

impl<'a> Cast<'a> {
    fn bind(h: &'a Heap, owner: V, reason: V) -> Result<Self, V> {
        Ok(Self {
            h,
            owner,
            execution: h.fixed(owner, skill::EXECUTION),
            timing: timing(h, owner)?,
            reason,
        })
    }
    fn get(&self, slot: usize) -> V {
        self.h.fixed(self.owner, slot)
    }
    fn timeline(&self, op: Operation) -> R {
        let timeline = self.get(skill::TIMELINE);
        if timeline.is_nullish() {
            return Ok(V::U);
        }
        timelines::perform(self.h, timeline, op)
    }
    fn record(&self, kind: V) -> Result<(), V> {
        skill::record(self.h, self.owner, &[kind]).map(drop)
    }
    fn advance(&self, timeline: f64, cooldown: f64) -> R {
        if !timeline.is_finite() || timeline < 0. || !cooldown.is_finite() || cooldown < 0. {
            return Err(self
                .h
                .error("skill deltas must be non-negative finite numbers"));
        }
        execution::advance(
            self,
            self.timing.duration,
            timeline,
            self.timing.advances_cooldown.then_some(cooldown),
        )?;
        Ok(V::U)
    }
}

impl Host for Cast<'_> {
    type Error = V;
    type Id = V;
    type Ending = (V, V);
    fn update<T>(&self, f: impl FnOnce(&mut Execution<V>) -> T) -> T {
        update(self.h, self.execution, f)
    }
    fn advance_cooldown(&self, frames: f64) -> Result<(), V> {
        if timers::advance(self.h, self.get(skill::COOLDOWN), frames)? {
            self.record(k::SKILL_COOLDOWN_READY)?;
        }
        Ok(())
    }
    fn cost_frame(&self) -> Result<Option<f64>, V> {
        Ok(self.timing.cost)
    }
    fn pay(&self) -> Result<(), V> {
        skill::apply_cost(self.h, self.owner, &[V::T]).map(drop)
    }
    fn exclusive(&self) -> Result<(), V> {
        let h = self.h;
        if self.timing.exclusive.is_some()
            && self.timing.can_interrupt(
                inspect(h, self.execution, |s| s.passed_frames),
                read::marked_can_interrupt(h, self.get(skill::RUNTIME_STATE))? == V::T,
            )
        {
            self.update(|s| s.executed_exclusive_callback = true);
            let dependencies = self.get(skill::DEPENDENCIES);
            let notify = read::on_skill_exclusive_time_executed(h, dependencies)?;
            if !notify.is_nullish() {
                h.call(
                    notify,
                    dependencies,
                    &[skill::transition_skill_id(h, self.owner, &[])?],
                )?;
            }
        }
        Ok(())
    }
    fn tick_timeline(&self, frame: f64, seconds: f64) -> Result<(), V> {
        self.timeline(Operation::Tick(frame, seconds)).map(drop)
    }
    fn complete(&self) -> Result<bool, V> {
        Ok(self.timeline(Operation::Complete)? == V::T)
    }
    fn capture(&self) -> Result<Self::Ending, V> {
        let attached = skill::capture_attached_buffs(self.h, self.owner, &[])?;
        let transition = self.get(skill::PENDING_TRANSITION);
        let next = if transition.is_nullish() {
            V::U
        } else {
            read::next_cast_id(self.h, transition)?
        };
        Ok((attached, next))
    }
    fn end_timeline(&self, at: f64) -> Result<(), V> {
        self.timeline(Operation::End(at)).map(drop)
    }
    fn finish_attached(&self, snapshot: &Self::Ending) -> Result<(), V> {
        skill::finish_attached_buffs(self.h, self.owner, &[snapshot.0]).map(drop)
    }
    fn finish_cooldown(&self) -> Result<(), V> {
        if timers::finish_cast(self.h, self.get(skill::COOLDOWN))? {
            self.record(k::SKILL_COOLDOWN_REFUNDED)?;
        }
        Ok(())
    }
    fn publish_end(&self, (_, next): Self::Ending) -> Result<(), V> {
        let h = self.h;
        // 结束通知可以同步重新施放，先断开本轮时间线。
        h.write_fixed(self.owner, skill::TIMELINE, V::NULL);
        port::write::timeline(h, self.get(skill::RUNTIME_STATE), V::NULL)?;
        if self.reason == V::U {
            self.record(k::SKILL_ENDED)?;
        } else {
            let data = h.object(&[(k::REASON, self.reason)]);
            if next != V::U {
                h.define(data, k::NEXT_CAST_ID, next);
            }
            skill::record(h, self.owner, &[k::SKILL_INTERRUPTED, data])?;
            let deps = self.get(skill::DEPENDENCIES);
            let interrupted = read::emit_skill_interrupted(h, deps)?;
            if !interrupted.is_nullish() {
                let payload = h.rest(skill::skill_event_payload(h, self.owner, &[])?, &[])?;
                h.define(payload, k::REASON, self.reason);
                h.call(interrupted, deps, &[payload])?;
            }
        }
        skill::emit_skill_end(h, self.owner, &[]).map(drop)
    }
}

pub(super) fn record(h: &Heap, owner: V, args: &[V]) -> R {
    emit(
        h,
        owner,
        arg(args, 0),
        Payload::Fields(arg(args, 1)),
        arg(args, 2),
        arg(args, 3),
    )
}

pub(super) fn record_interval(h: &Heap, owner: V, kind: V, start: f64) -> R {
    emit(h, owner, kind, Payload::Interval(start), V::U, V::U)
}

enum Payload {
    Fields(V),
    Interval(f64),
}

fn emit(h: &Heap, owner: V, event: V, data: Payload, target: V, produced: V) -> R {
    let dependencies = h.fixed(owner, skill::DEPENDENCIES);
    let receipt = read::receipt(h, dependencies)?;
    let clock = frames::clock(h, read::clock(h, dependencies)?);
    let frame = V::num(clock.frame);
    let time = V::num(clock.time());
    let source = read::event_source_id(h, h.fixed(owner, skill::HOST_IDENTITY))?;
    let id = read::skill_id(h, h.fixed(owner, skill::PROGRAM))?;
    let cast = read::cast_id(h, h.fixed(owner, skill::RUNTIME_STATE))?;
    use port::rows;
    let payload = match data {
        Payload::Interval(start) if cast.is_nullish() => rows::interval(h, id, V::num(start)),
        Payload::Interval(start) => rows::cast_interval(h, id, cast, V::num(start)),
        Payload::Fields(value) if value.is_nullish() && cast.is_nullish() => {
            rows::definition(h, id)
        }
        Payload::Fields(value) if value.is_nullish() => rows::instance(h, id, cast),
        Payload::Fields(value) => {
            let mut fields = heap::Fields::with_capacity(4);
            fields.insert(k::SKILL_ID, id);
            if !cast.is_nullish() {
                fields.insert(k::CAST_ID, cast);
            }
            h.extend_fields(&mut fields, value)?;
            h.alloc(Data::from_fields(fields))
        }
    };
    if receipts::record_skill(
        h,
        receipt,
        &receipts::SkillEvent {
            frame,
            time,
            event,
            source,
            data: payload,
            produced,
            target,
        },
    )? {
        return Ok(V::U);
    }
    let record = port::call::record(h, receipt)?;
    let entry = match (produced, target) {
        (V::U, V::U) => rows::skill(h, frame, time, event, source, payload),
        (V::U, t) => rows::targeted(h, frame, time, event, source, t, payload),
        (p, V::U) => rows::produced(h, frame, time, event, source, p, payload),
        (p, t) => rows::targeted_produced(h, frame, time, event, source, p, t, payload),
    };
    record.invoke(h, receipt, &[entry, k::TAKE])?;
    Ok(V::U)
}

pub(super) fn advance(h: &Heap, owner: V, timeline: f64, cooldown: f64) -> R {
    Cast::bind(h, owner, V::U)?.advance(timeline, cooldown)
}

pub(super) fn tick(h: &Heap, owner: V, seconds: f64) -> R {
    execution::tick(&Cast::bind(h, owner, V::U)?, seconds)?;
    Ok(V::U)
}

pub(super) fn finish(h: &Heap, owner: V, reason: V) -> R {
    execution::finish(&Cast::bind(h, owner, reason)?)?;
    Ok(V::U)
}
