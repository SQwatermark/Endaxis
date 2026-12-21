//! 一个 Wasm 实例对应一个战斗会话。进度和保存点由 Rust 管理，跨边界只有命令与回执。
use super::{sessions_ports as port, *};
use crate::battle::receipts::Publication;
use crate::battle::schedule::{Input, Runtime, Schedule};
use port::{
    combat_input_schedule as plan, combat_input_schedule_checkpoint as checkpoint,
    combat_runtime_session as runtime, keys as k, read,
    standard_player_damage_combat_session as combat,
};
use std::collections::BTreeMap;

type Id = u64;
fn frame(v: V) -> Option<i64> {
    if !v.is_num() {
        return None;
    }
    let n = v.number();
    (n.abs() <= 9007199254740991. && n.fract() == 0.).then_some(n as i64)
}

struct Inputs<'a> {
    h: &'a Heap,
    plan: V,
    runtime: V,
    skills: V,
    assembly: V,
    continuation: Option<V>,
}

impl Runtime<V> for Inputs<'_> {
    type Error = V;
    fn pending(&self) -> Result<bool, V> {
        Ok(self.skills != V::U && skill_inputs::pending(self.h, self.skills)?)
    }
    fn empty(&self, count: i64) -> Result<(), V> {
        runtime::advance_frames(self.h, self.runtime, &[V::num(count as f64)]).map(drop)
    }
    fn submit(&self, input: Option<V>, initial: bool) -> Result<(), V> {
        if !initial && input.is_none() {
            if let Some(apply) = self.continuation {
                if !frames::needs_buttons(self.h, self.assembly)? {
                    return runtime::apply_live_input(self.h, self.runtime, &[apply]).map(drop);
                }
            }
        }
        let submitted = plan::frame_input(self.h, self.plan, &[input.unwrap_or(V::U)])?;
        if initial {
            runtime::apply_initial_input(self.h, self.runtime, &[submitted])?;
        } else {
            runtime::advance_input_frame(self.h, self.runtime, &[submitted])?;
        }
        Ok(())
    }
}

struct Branch {
    plan: V,
    session: V,
    runtime: V,
    schedule: Schedule<V>,
}
impl Branch {
    fn bind(h: &Heap, owner: V) -> Result<Self, V> {
        let session = h.fixed(owner, plan::SESSION);
        let runtime = h.fixed(session, combat::RUNTIME);
        let list = read::inputs(h, h.fixed(owner, plan::PLAN))?;
        let items = h
            .array_values(list)
            .into_iter()
            .map(|value| {
                let frame = h.num(read::frame(h, value)?) as i64;
                Ok(Input { frame, value })
            })
            .collect::<Result<Vec<_>, V>>()?;
        let next = h.num(h.fixed(owner, plan::NEXT_INDEX)) as usize;
        let schedule = Schedule::bind(items, next);
        Ok(Self {
            plan: owner,
            session,
            runtime,
            schedule,
        })
    }
    fn frame(&self, h: &Heap) -> Result<i64, V> {
        Ok(h.num(runtime::frame(h, self.runtime, &[])?) as i64)
    }
    fn advance(&mut self, h: &Heap, end: i64) -> Result<(), V> {
        plan::assert_current(h, self.plan, &[])?;
        let current = self.frame(h)?;
        if end < current {
            return Err(h.error("candidate end frame must be at or after the current frame"));
        }
        let initial = h.truth(runtime::initial_input_pending(h, self.runtime, &[])?);
        let skills = h.fixed(self.plan, plan::SKILLS);
        let assembly = h.fixed(self.runtime, runtime::CURRENT);
        // 录制按键和自定义技能程序仍需收集当帧已执行的输入，交给完整的输入端口处理。
        let continuation = (skills != V::U
            && h.collection_len(h.fixed(self.plan, plan::CUSTOM_SKILL_PROGRAMS_BY_CAST_ID)) == 0)
            .then(|| h.function(frames::advance_continuation, &[skills], assembly));
        let inputs = Inputs {
            h,
            plan: self.plan,
            runtime: self.runtime,
            skills,
            assembly,
            continuation,
        };
        self.schedule.advance(&inputs, current, end, initial)?;
        h.write_fixed(
            self.plan,
            plan::INPUT_BOUNDARY,
            runtime::next_input_frame(h, self.runtime, &[])?,
        );
        Ok(())
    }
}

enum Command {
    Advance,
    Collect,
    Save,
    Restore,
    ReplaceFuture,
    Release,
    Reset,
}

impl Command {
    fn parse(h: &Heap, input: V) -> Result<Self, V> {
        Ok(match read::kind(h, input)? {
            k::ADVANCE => Self::Advance,
            k::COLLECT => Self::Collect,
            k::SAVE => Self::Save,
            k::RESTORE => Self::Restore,
            k::REPLACE_FUTURE => Self::ReplaceFuture,
            k::RELEASE => Self::Release,
            k::RESET => Self::Reset,
            _ => return Err(h.error("Unknown battle command")),
        })
    }
}

pub(crate) struct Session {
    input: V,
    current: Branch,
    end: i64,
    batch: i64,
    next_id: Id,
    saved: BTreeMap<Id, V>,
    previous: Publication<V>,
}

impl Session {
    pub(crate) fn new(h: &Heap, input: V, batch: u32) -> Result<Self, V> {
        let current = Branch::bind(h, port::start(h, &[input])?)?;
        let end = frame(read::end_frame(h, input)?).ok_or_else(|| h.error("Invalid end frame"))?;
        Ok(Self {
            input,
            current,
            end,
            batch: i64::from(batch),
            next_id: 1,
            saved: BTreeMap::new(),
            previous: Publication::empty(),
        })
    }
    pub(crate) fn roots(&self, roots: &mut Vec<V>) {
        roots.extend([self.input, self.current.plan]);
        roots.extend(self.saved.values().copied());
    }
    pub(crate) fn retain(&mut self, marked: &[bool]) {
        self.previous.retain(|id| marked[id.index()]);
    }
    fn next(&mut self) -> Id {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn collect(&mut self, h: &Heap, base: V) -> R {
        let snapshot = combat::collect_result(h, self.current.session, &[])?;
        let history = read::history(h, snapshot)?;
        let output = h.rest(snapshot, &[k::HISTORY])?;
        let compatible = base == V::num(self.previous.id as f64);
        let id = self.next();
        let head = receipts::head(h, history);
        let (prefix, entries) = self.previous.publish(h, head, id, compatible);
        h.define(output, k::ID, V::num(id as f64));
        h.define(output, k::RECEIPT_PREFIX, V::num(prefix as f64));
        h.define(output, k::ENTRIES, h.array(entries));
        Ok(output)
    }

    pub(crate) fn dispatch(&mut self, h: &Heap, payload: V) -> R {
        let command = Command::parse(h, payload)?;
        match command {
            Command::Advance | Command::Collect => {
                let at = read::frame(h, payload)?;
                if at != V::U {
                    let Some(to) = frame(at).filter(|&f| f <= self.end) else {
                        return Err(h.error("Requested frame exceeds the compiled battle range"));
                    };
                    let limit = self.current.frame(h)? + self.batch;
                    self.current.advance(h, to.min(limit))?;
                    if to > limit {
                        return Ok(V::U);
                    }
                } else if matches!(command, Command::Advance) {
                    return Err(
                        h.error("candidate end frame must be at or after the current frame")
                    );
                }
                if matches!(command, Command::Collect) {
                    return self.collect(h, read::receipt_base_id(h, payload)?);
                }
            }
            Command::Save => {
                let saved = plan::save(h, self.current.plan, &[])?;
                let boundary = runtime::next_input_frame(h, self.current.runtime, &[])?;
                let id = self.next();
                self.saved.insert(id, saved);
                return Ok(h.object(&[(k::ID, V::num(id as f64)), (k::BOUNDARY, boundary)]));
            }
            Command::Restore | Command::ReplaceFuture | Command::Release => {
                let id = read::id(h, payload)?;
                let found = frame(id)
                    .filter(|&n| n > 0)
                    .and_then(|n| self.saved.get(&(n as Id)).map(|&cut| (n as Id, cut)));
                let (id, cut) = found.ok_or_else(|| h.error("Unknown combat input checkpoint"))?;
                if matches!(command, Command::Release) {
                    self.saved.remove(&id);
                } else {
                    let plan = if matches!(command, Command::Restore) {
                        checkpoint::fork(h, cut, &[])?
                    } else {
                        checkpoint::replace_future(h, cut, &[read::plan(h, payload)?])?
                    };
                    self.current = Branch::bind(h, plan)?;
                }
            }
            Command::Reset => {
                self.current = Branch::bind(h, port::start(h, &[self.input])?)?;
                self.previous = Publication::empty();
            }
        }
        let frame = self.current.frame(h)?;
        Ok(h.object(&[(k::FRAME, V::num(frame as f64))]))
    }
}
