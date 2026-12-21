//! SkillCooldown 和独立冷却函数指向同一份状态。动态倍率仅在原调用位置求值，
//! 宿主回调期间不持有状态借用，回调可以再次访问这笔冷却。
pub(super) use super::battle::timers::Change;
use super::{
    battle::timers::{self as domain, Snapshot, Timer, TimerResult},
    timer_records as records,
    timers_ports::{read, skill_cooldown as skill, write},
    *,
};

#[inline]
pub(super) fn number(value: V) -> f64 {
    if value.is_num() {
        value.number()
    } else {
        f64::NAN
    }
}

#[inline]
pub(super) fn delta(value: V) -> f64 {
    if value == V::U {
        1.0
    } else {
        number(value)
    }
}

pub(super) fn read_timer(h: &Heap, handle: V) -> Result<Timer, V> {
    if handle.is_ref() {
        if let Some(t) = h.read(handle, |data| match data {
            Data::Timer(t) => Some(*t),
            _ => None,
        }) {
            return Ok(t);
        }
    }
    Ok(Timer {
        period: h.num(read::period(h, handle)?),
        remaining: h.num(read::remaining(h, handle)?),
        passed: h.num(read::passed(h, handle)?),
    })
}

fn edit<T>(h: &Heap, handle: V, op: impl Fn(&mut Timer) -> TimerResult<T>) -> Result<T, V> {
    if handle.is_ref() {
        let result = h.change(handle, |obj| match &mut obj.data {
            Data::Timer(t) if !obj.frozen => Some(op(t)),
            _ => None,
        });
        if let Some(value) = result {
            return value.map_err(|message| h.error(message));
        }
    }
    // 外部传入的普通状态仍在原对象上写回，不替换计时器引用。
    let previous = read_timer(h, handle)?;
    let mut t = previous;
    let result = op(&mut t).map_err(|message| h.error(message))?;
    if t.period.to_bits() != previous.period.to_bits() {
        write::period(h, handle, V::num(t.period))?;
    }
    if t.remaining.to_bits() != previous.remaining.to_bits() {
        write::remaining(h, handle, V::num(t.remaining))?;
    }
    if t.passed.to_bits() != previous.passed.to_bits() {
        write::passed(h, handle, V::num(t.passed))?;
    }
    Ok(result)
}

pub(super) fn is_periodic_timer_valid(h: &Heap, state: V) -> R {
    Ok(V::bool(read_timer(h, state)?.valid()))
}
pub(super) fn is_periodic_timer_ready(h: &Heap, state: V) -> R {
    Ok(V::bool(read_timer(h, state)?.ready()))
}
pub(super) fn read_periodic_timer_progress(h: &Heap, state: V) -> R {
    Ok(V::num(read_timer(h, state)?.progress()))
}
pub(super) fn reset_periodic_timer(h: &Heap, state: V, period: V, wait: V) -> R {
    let period = h.num(period);
    let wait = h.truth(wait);
    edit(h, state, |t| Ok(t.reset(period, wait)))?;
    Ok(V::U)
}
pub(super) fn set_periodic_timer_remaining(h: &Heap, state: V, remaining: V) -> R {
    edit(h, state, |t| t.set_remaining(number(remaining)))?;
    Ok(V::U)
}
pub(super) fn invalidate_periodic_timer(h: &Heap, state: V) -> R {
    edit(h, state, |t| Ok(t.invalidate()))?;
    Ok(V::U)
}
pub(super) fn update_periodic_timer(h: &Heap, state: V, seconds: V) -> R {
    let delta = h.num(seconds);
    edit(h, state, |t| t.update(delta)).map(V::bool)
}

pub(super) fn is_skill_cooldown_ready(h: &Heap, readiness: V) -> R {
    if h.truth(read::one_ready(h, readiness)?) {
        return Ok(V::T);
    }
    let passed = number(read::max_passed_time(h, readiness)?);
    let commit = number(read::start_cd_frame(h, readiness)?);
    domain::before_commit(passed, commit, records::frames_per_second(h))
        .map(V::bool)
        .map_err(|message| h.error(message))
}

pub(super) fn compile_skill_cooldown(h: &Heap, period: V, commit: V) -> R {
    if period == V::U {
        return Ok(h.record(records::EMPTY_PROGRAM, &[V::num(0.0), V::F]));
    }
    domain::check_program(number(period), (commit != V::U).then(|| number(commit)))
        .map_err(|message| h.error(message))?;
    Ok(h.record(records::PROGRAM, &[period, commit, V::T]))
}

pub(super) fn create_skill_cooldown_state(h: &Heap, program: V) -> R {
    let handle = if h.truth(read::configured(h, program)?) {
        let mut timer = Timer::default();
        timer.reset(h.num(read::period_frames(h, program)?), false);
        h.alloc(Data::Timer(timer))
    } else {
        V::U
    };
    Ok(h.record(records::STATE, &[handle, V::F]))
}

fn timer(h: &Heap, state: V) -> Result<Option<Timer>, V> {
    let handle = read::timer(h, state)?;
    if handle == V::U {
        Ok(None)
    } else {
        read_timer(h, handle).map(Some)
    }
}

pub(super) fn read_skill_cooldown(h: &Heap, state: V) -> R {
    let view = Snapshot::read(timer(h, state)?);
    Ok(h.record(
        records::SNAPSHOT,
        &[
            V::bool(view.configured),
            V::bool(view.ready),
            V::num(view.remaining_frames),
            V::num(view.progress),
        ],
    ))
}

fn reserve(h: &Heap, state: V, program: V, resolve: impl FnOnce(V) -> R) -> Result<bool, V> {
    let handle = read::timer(h, state)?;
    if handle == V::U {
        return Ok(true);
    }
    if !read_timer(h, handle)?.ready() {
        write::reserved_by_current_cast(h, state, V::F)?;
        return Ok(false);
    }
    let period = resolve(read::period_frames(h, program)?)?;
    if !number(period).is_finite() {
        return Err(h.error(&format!(
            "skill cooldown period must be finite, received {}",
            h.string(period)
        )));
    }
    let reserved = edit(h, handle, |t| {
        t.reset(period.number(), true);
        Ok(t.valid())
    })?;
    write::reserved_by_current_cast(h, state, V::bool(reserved))?;
    Ok(true)
}

pub(super) fn reserve_skill_cooldown(h: &Heap, state: V, program: V, resolver: V) -> R {
    reserve(h, state, program, |base| h.call(resolver, V::U, &[base])).map(V::bool)
}

#[inline]
pub(super) fn change(h: &Heap, state: V, request: Change) -> Result<bool, V> {
    request.validate().map_err(|message| h.error(message))?;
    let handle = read::timer(h, state)?;
    if handle == V::U {
        return Ok(false);
    }
    edit(h, handle, |t| request.apply(t))
}
pub(super) fn advance_timer(h: &Heap, timer: V, frames: f64) -> Result<bool, V> {
    let request = Change::Advance(frames);
    request.validate().map_err(|message| h.error(message))?;
    edit(h, timer, |t| request.apply(t))
}

pub(super) fn advance_skill_cooldown(h: &Heap, state: V, frames: V) -> R {
    change(h, state, Change::Advance(delta(frames))).map(V::bool)
}

pub(super) fn override_skill_cooldown(h: &Heap, state: V, program: V, ready: V) -> R {
    write::reserved_by_current_cast(h, state, V::F)?;
    let frames = if h.truth(ready) {
        0.0
    } else {
        number(read::period_frames(h, program)?)
    };
    change(h, state, Change::SetFrames(frames)).map(V::bool)
}

fn finish(h: &Heap, state: V, program: V) -> Result<bool, V> {
    let handle = read::timer(h, state)?;
    if !h.truth(read::reserved_by_current_cast(h, state)?) || handle == V::U {
        return Ok(false);
    }
    write::reserved_by_current_cast(h, state, V::F)?;
    let commit = read::commit_frame(h, program)?;
    if commit == V::U {
        return Ok(false);
    }
    let base = h.num(read::period_frames(h, program)?);
    edit(h, handle, |t| Ok(t.refund(base, commit.number())))
}
pub(super) fn finish_skill_cooldown_cast(h: &Heap, state: V, program: V) -> R {
    finish(h, state, program).map(V::bool)
}

pub(super) fn prepare_ready_skill_cooldown_set(h: &Heap, state: V, period: V) -> R {
    if !number(period).is_finite() {
        return Err(h.error("skill cooldown period must be finite"));
    }
    let handle = read::timer(h, state)?;
    if handle != V::U {
        edit(h, handle, |t| {
            if t.ready() {
                t.reset(period.number(), false);
            }
            Ok(())
        })?;
    }
    Ok(V::U)
}

pub(super) fn constructor(h: &Heap, owner: V, period: V, commit: V, resolver: V, restored: V) -> R {
    let program = compile_skill_cooldown(h, period, commit)?;
    h.write_fixed(owner, skill::PROGRAM, program);
    let state = if restored.is_nullish() {
        create_skill_cooldown_state(h, program)?
    } else {
        restored
    };
    h.write_fixed(owner, skill::STATE, state);
    h.write_fixed(
        owner,
        skill::RESOLVE_PERIOD_FRAMES,
        if period == V::U { V::U } else { resolver },
    );
    Ok(V::U)
}

#[inline]
pub(super) fn state(h: &Heap, owner: V) -> V {
    h.fixed(owner, skill::STATE)
}

pub(crate) fn ready(h: &Heap, owner: V) -> Result<bool, V> {
    Ok(timer(h, state(h, owner))?.is_none_or(Timer::ready))
}

pub(crate) fn can_cast(h: &Heap, owner: V) -> Result<bool, V> {
    let Some(t) = timer(h, state(h, owner))? else {
        return Ok(true);
    };
    if t.ready() {
        return Ok(true);
    }
    let commit = read::commit_frame(h, h.fixed(owner, skill::PROGRAM))?;
    if commit == V::U {
        return Ok(false);
    }
    let fps = records::frames_per_second(h);
    domain::before_commit(t.passed / fps, number(commit), fps).map_err(|message| h.error(message))
}

pub(super) fn cast_readiness(h: &Heap, owner: V) -> R {
    let Some(t) = timer(h, state(h, owner))? else {
        return Ok(V::NULL);
    };
    let commit = read::commit_frame(h, h.fixed(owner, skill::PROGRAM))?;
    if commit == V::U {
        return Ok(V::NULL);
    }
    Ok(h.record(
        records::READINESS,
        &[
            V::bool(t.ready()),
            V::num(t.passed / records::frames_per_second(h)),
            commit,
        ],
    ))
}

fn resolve_period(h: &Heap, owner: V, base: V) -> R {
    let resolve = h.fixed(owner, skill::RESOLVE_PERIOD_FRAMES);
    if resolve.is_nullish() {
        return Ok(base);
    }
    let value = h.call(resolve, owner, &[base])?;
    Ok(if value.is_nullish() { base } else { value })
}

pub(crate) fn try_reserve(h: &Heap, owner: V) -> Result<bool, V> {
    reserve(h, state(h, owner), h.fixed(owner, skill::PROGRAM), |base| {
        resolve_period(h, owner, base)
    })
}

pub(crate) fn advance(h: &Heap, owner: V, delta: f64) -> Result<bool, V> {
    change(h, state(h, owner), Change::Advance(delta))
}

pub(super) fn override_by_timeline(h: &Heap, owner: V, ready: V) -> R {
    override_skill_cooldown(h, state(h, owner), h.fixed(owner, skill::PROGRAM), ready)
}

pub(super) fn prepare_set(h: &Heap, owner: V) -> R {
    let state = state(h, owner);
    if timer(h, state)?.is_some_and(Timer::ready) {
        let base = read::period_frames(h, h.fixed(owner, skill::PROGRAM))?;
        let period = resolve_period(h, owner, base)?;
        // 倍率回调可能重入修改冷却，准备动作内部应按当前状态再检查一次。
        prepare_ready_skill_cooldown_set(h, state, period)?;
    }
    Ok(V::U)
}

pub(crate) fn finish_cast(h: &Heap, owner: V) -> Result<bool, V> {
    finish(h, state(h, owner), h.fixed(owner, skill::PROGRAM))
}
