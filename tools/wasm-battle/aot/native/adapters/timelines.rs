//! 固定区间和动作绑定只从声明读取一次。重入只共享游标及当前正在进入的区间。
use super::{timelines_ports as port, *};
use crate::battle::timeline::{Host, Interval, InvalidInterval, Progress, Schedule, Timeline};
use crate::bindings::{Notifications, Sequence, SequencePorts, TimelinePlan};
use port::{
    call, combat_action_sequence_runtime as runtime, keys as k, read, skill_runtime as owner,
    timeline_action_processor as processor,
};
use std::rc::Rc;

fn schedule(h: &Heap, actions: V) -> Result<Rc<Schedule>, V> {
    h.action_programs.timelines.resolve(actions, || {
        let n = h.collection_len(actions);
        let mut intervals = Vec::with_capacity(n);
        for source in 0..n {
            let item = h.array_get(actions, source);
            let start = read::start_frame(h, item)?;
            let end = read::end_frame(h, item)?;
            intervals.push(Interval {
                source,
                start: if start.is_num() {
                    start.number()
                } else {
                    f64::NAN
                },
                end: (end != V::U).then(|| if end.is_num() { end.number() } else { f64::NAN }),
            });
        }
        Schedule::compile(intervals)
            .map(Rc::new)
            .map_err(|e| match e {
                InvalidInterval::Start(i) => {
                    h.error(&format!("timeline action {i} must use an integer frame"))
                }
                InvalidInterval::End(i) => h.error(&format!(
                    "timeline action {i} must use endFrame >= startFrame"
                )),
            })
    })
}

fn sequence(h: &Heap, graph: V) -> Result<Sequence, V> {
    if h.known_instance(graph, port::action_graph_execution::LAYOUT) {
        return Ok(Sequence::Graph(graph));
    }
    Ok(Sequence::Custom(Box::new(SequencePorts {
        reset: call::reset(h, graph)?.bind(h, graph),
        execute: call::execute(h, graph)?.bind(h, graph),
        tick: call::tick(h, graph)?.bind(h, graph),
        end: call::end(h, graph)?.bind(h, graph),
    })))
}

pub(super) fn skill(h: &Heap, skill: V, saved: V) -> R {
    let runtime = owner::sequence_runtime(h, skill, &[])?;
    let actions = read::timeline_actions(h, h.fixed(skill, owner::PROGRAM))?;
    create(
        h,
        actions,
        saved,
        Notifications::Skill(skill),
        |input, state| runtime::create_sequence(h, runtime, &[input, V::U, state]),
    )
}

pub(super) fn bind(h: &Heap, args: &[V]) -> R {
    let actions = arg(args, 0);
    let bind = arg(args, 1);
    let lifecycle = arg(args, 2);
    let optional = |v: V| (!v.is_nullish()).then(|| h.bind_callback(v, lifecycle));
    let started = optional(read::started(h, lifecycle)?);
    let ended = optional(read::ended(h, lifecycle)?);
    let notifications = if started.is_some() || ended.is_some() {
        Notifications::Other {
            started,
            ended,
            actions: vec![V::U; h.collection_len(actions)].into_boxed_slice(),
        }
    } else {
        Notifications::None
    };
    let callback = h.bind_callback(bind, V::U);
    create(h, actions, arg(args, 3), notifications, |input, state| {
        callback.invoke(h, &[input, state])
    })
}

// 创建次序决定调用身份，切面和推进游标则使用按起始帧排序的下标。
fn create(
    h: &Heap,
    actions: V,
    saved: V,
    mut notifications: Notifications,
    bind: impl Fn(V, V) -> R,
) -> R {
    let n = h.collection_len(actions);
    let prior = if saved.is_nullish() {
        None
    } else {
        let sequences = read::sequences(h, saved)?;
        if h.collection_len(sequences) != n {
            return Err(h.error("timeline state does not match program length"));
        }
        Some(sequences)
    };
    let schedule = schedule(h, actions)?;
    let mut sequences = Vec::with_capacity(n);
    sequences.resize_with(n, || Sequence::Graph(V::U));
    let mut states = if prior.is_none() {
        vec![V::U; n]
    } else {
        Vec::new()
    };
    for (source, &index) in schedule.by_source().iter().enumerate() {
        let original = h.array_get(actions, source);
        let previous = prior.map_or(V::U, |list| h.array_get(list, index));
        let graph = bind(read::sequence(h, original)?, previous)?;
        let state = read::runtime_state(h, graph)?;
        if prior.is_some() {
            if state != previous {
                return Err(h.error("timeline sequence is not bound to the supplied state"));
            }
        } else {
            states[index] = state;
        }
        if let Notifications::Other {
            actions: entries, ..
        } = &mut notifications
        {
            let action = h.rest(original, &[])?;
            h.define(action, k::SEQUENCE, graph);
            entries[index] = action;
        }
        sequences[index] = sequence(h, graph)?;
    }
    let (state, progress) = if prior.is_some() {
        (saved, read::scheduling(h, saved)?)
    } else {
        let progress = h.alloc(Data::Timeline(Box::default()));
        (port::rows::state(h, progress, h.array(states)), progress)
    };
    let plan = TimelinePlan {
        timeline: Timeline::bind(schedule),
        progress,
        sequences: sequences.into_boxed_slice(),
        notifications,
    };
    processor::new(h, &[h.alloc(Data::TimelinePlan(Rc::new(plan))), state])
}

struct Execution<'a> {
    heap: &'a Heap,
    plan: &'a TimelinePlan,
}

impl Execution<'_> {
    fn notify(&self, opening: bool, index: usize, frame: f64) -> Result<(), V> {
        match &self.plan.notifications {
            Notifications::Skill(skill) => {
                let event = if opening {
                    k::TIMELINE_ACTION_STARTED
                } else {
                    k::TIMELINE_ACTION_ENDED
                };
                skills::record_interval(
                    self.heap,
                    *skill,
                    event,
                    self.plan.timeline.interval(index).start,
                )?;
            }
            Notifications::Other {
                started,
                ended,
                actions,
            } => {
                if let Some(callback) = if opening { started } else { ended } {
                    let source = self.plan.timeline.interval(index).source;
                    callback.invoke(
                        self.heap,
                        &[actions[index], V::num(source as f64), V::num(frame)],
                    )?;
                }
            }
            Notifications::None => {}
        }
        Ok(())
    }
}

impl Host for Execution<'_> {
    type Error = V;
    fn update<T>(&self, visit: impl FnOnce(&mut Progress) -> T) -> T {
        self.heap.timeline(self.plan.progress, visit)
    }
    fn reset(&self, index: usize) -> Result<(), V> {
        match &self.plan.sequences[index] {
            Sequence::Graph(graph) => actions::reset(self.heap, *graph, V::U),
            Sequence::Custom(c) => c.reset.invoke(self.heap, &[]),
        }
        .map(drop)
    }
    fn execute(&self, index: usize) -> Result<(), V> {
        match &self.plan.sequences[index] {
            Sequence::Graph(graph) => actions::execute(self.heap, *graph, false),
            Sequence::Custom(c) => c.execute.invoke(self.heap, &[]),
        }
        .map(drop)
    }
    fn tick(&self, index: usize, delta: f64) -> Result<(), V> {
        match &self.plan.sequences[index] {
            Sequence::Graph(graph) => actions::tick(self.heap, *graph, V::num(delta)),
            Sequence::Custom(c) => c.tick.invoke(self.heap, &[V::num(delta)]),
        }
        .map(drop)
    }
    fn end(&self, index: usize) -> Result<(), V> {
        match &self.plan.sequences[index] {
            Sequence::Graph(graph) => actions::end(self.heap, *graph),
            Sequence::Custom(c) => c.end.invoke(self.heap, &[]),
        }
        .map(drop)
    }
    fn started(&self, index: usize, frame: f64) -> Result<(), V> {
        self.notify(true, index, frame)
    }
    fn ended(&self, index: usize, frame: f64) -> Result<(), V> {
        self.notify(false, index, frame)
    }
}

pub(super) enum Operation {
    Complete,
    Reset,
    Tick(f64, f64),
    Jump(f64, f64),
    Finish(f64),
    End(f64),
}

pub(super) fn perform(h: &Heap, receiver: V, op: Operation) -> R {
    let plan = h.read(h.fixed(receiver, processor::HOST), |d| {
        let Data::TimelinePlan(plan) = d else {
            unreachable!("timeline plan")
        };
        Rc::clone(plan)
    });
    let host = Execution {
        heap: h,
        plan: &plan,
    };
    match op {
        Operation::Complete => return Ok(V::bool(plan.timeline.complete(&host))),
        Operation::Reset => plan.timeline.reset(&host)?,
        Operation::Tick(frame, delta) => plan.timeline.tick(&host, frame, delta)?,
        Operation::Jump(dest, frame) => {
            if dest.fract() != 0.0 {
                return Err(h.error("timeline jump destination must use an integer frame"));
            }
            if dest < frame {
                return Err(h.error("backward timeline jumps are not supported"));
            }
            plan.timeline.jump(&host, dest)?;
        }
        Operation::Finish(frame) => plan.timeline.finish(&host, frame)?,
        Operation::End(frame) => plan.timeline.end(&host, frame)?,
    }
    Ok(V::U)
}
