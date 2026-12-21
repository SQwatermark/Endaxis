//! 目录、账本和钩子属于当前装配。切面只保存阶段和帧，构造器按原程序重新定位切入切出游标。
use super::super::battle::enemies::{self as rules, Kind, Phase, Timeline, Transition};
use super::enemies_ports::{
    self as port, combat_runtime_assembly as assembly, enemy_life_runtime as runtime,
    enemy_lifecycle as lifecycle, keys as k, read, write,
};
use super::{Heap, ENEMY_TRANSITION, R, V};

fn phase_value(phase: Phase) -> V {
    match phase {
        Phase::Unspawned => k::UNSPAWNED,
        Phase::Present => k::PRESENT,
        Phase::Absent => k::ABSENT,
        Phase::Dead => k::DEAD,
    }
}

fn event(h: &Heap, transition: Transition) -> V {
    let kind = match transition.kind {
        Kind::Spawn => k::SPAWN,
        Kind::Enter => k::ENTER,
        Kind::Leave => k::LEAVE,
        Kind::Death => k::DEATH,
    };
    h.record(
        ENEMY_TRANSITION,
        &[
            kind,
            V::num(transition.frame),
            phase_value(transition.previous),
            phase_value(transition.current),
        ],
    )
}

struct Life<'a> {
    h: &'a Heap,
    owner: V,
    program: V,
    state: V,
}

impl<'a> Life<'a> {
    fn new(h: &'a Heap, owner: V) -> Self {
        Self {
            h,
            owner,
            program: h.fixed(owner, lifecycle::PROGRAM),
            state: h.fixed(owner, lifecycle::RUNTIME_STATE),
        }
    }
}

impl Timeline for Life<'_> {
    type Error = V;

    fn invalid(&self, message: &'static str) -> V {
        let error = self.h.error(message);
        self.h.define(error, k::NAME, k::RANGE_ERROR);
        error
    }
    fn last_frame(&self) -> Result<Option<f64>, V> {
        let value = read::last_frame(self.h, self.state)?;
        Ok((value != V::NULL).then(|| value.number()))
    }
    fn set_frame(&self, frame: f64) -> Result<(), V> {
        write::last_frame(self.h, self.state, V::num(frame)).map(drop)
    }
    fn spawn(&self) -> Result<f64, V> {
        Ok(read::spawn_frame(self.h, self.program)?.number())
    }
    fn manual_death(&self) -> Result<Option<f64>, V> {
        let value = read::death_frame(self.h, self.program)?;
        Ok((value != V::NULL).then(|| value.number()))
    }
    fn set_death(&self, frame: f64) -> Result<(), V> {
        write::death_frame(self.h, self.state, V::num(frame)).map(drop)
    }
    fn phase(&self) -> Result<Phase, V> {
        match read::phase(self.h, self.state)? {
            k::UNSPAWNED => Ok(Phase::Unspawned),
            k::PRESENT => Ok(Phase::Present),
            k::ABSENT => Ok(Phase::Absent),
            k::DEAD => Ok(Phase::Dead),
            _ => Err(self.h.error("unknown enemy lifecycle phase")),
        }
    }
    fn set_phase(&self, phase: Phase) -> Result<(), V> {
        write::phase(self.h, self.state, phase_value(phase)).map(drop)
    }
    fn next_presence(&self) -> Result<Option<(f64, bool)>, V> {
        let h = self.h;
        let cursor = h
            .fixed(self.owner, lifecycle::NEXT_PRESENCE_CHANGE)
            .number() as usize;
        let changes = read::presence_changes(h, self.program)?;
        if cursor >= h.collection_len(changes) {
            return Ok(None);
        }
        let change = h.array_get(changes, cursor);
        Ok(Some((
            read::frame(h, change)?.number(),
            h.truth(read::present(h, change)?),
        )))
    }
    fn consume_presence(&self) {
        let index = self
            .h
            .fixed(self.owner, lifecycle::NEXT_PRESENCE_CHANGE)
            .number();
        self.h.write_fixed(
            self.owner,
            lifecycle::NEXT_PRESENCE_CHANGE,
            V::num(index + 1.0),
        );
    }
}

pub(super) fn alive(h: &Heap, owner: V) -> R {
    Ok(V::bool(Life::new(h, owner).phase()?.alive()))
}

pub(super) fn present(h: &Heap, owner: V) -> R {
    Ok(V::bool(Life::new(h, owner).phase()? == Phase::Present))
}

pub(super) fn uses_dummy_health_checks(h: &Heap, owner: V) -> R {
    Ok(V::bool(
        !h.truth(h.fixed(owner, lifecycle::AUTOMATIC_DEATH))
            && Life::new(h, owner).phase()?.alive(),
    ))
}

pub(super) fn advance(h: &Heap, owner: V, frame: V, transition: V, death: V) -> R {
    let publish = h.bind_callback(transition, V::U);
    let request = h.bind_callback(death, V::U);
    rules::advance(
        &Life::new(h, owner),
        frame.number(),
        |change| publish.invoke(h, &[event(h, change)]).map(drop),
        |at| request.invoke(h, &[V::num(at)]).map(drop),
    )?;
    Ok(V::U)
}

pub(super) fn confirm_death(h: &Heap, owner: V, frame: V, transition: V) -> R {
    rules::confirm_death(&Life::new(h, owner), frame.number(), |change| {
        h.bind_callback(transition, V::U)
            .invoke(h, &[event(h, change)])
            .map(drop)
    })
    .map(V::bool)
}

pub(super) fn advance_frame(h: &Heap, owner: V, frame: V) -> R {
    let life = Life::new(h, h.fixed(owner, runtime::LIFECYCLE));
    rules::advance(
        &life,
        frame.number(),
        |change| {
            let hooks = h.fixed(owner, runtime::HOOKS);
            let event = event(h, change);
            h.bind_callback(read::transition(h, hooks)?, hooks)
                .invoke(h, &[event])?;
            if read::kind(h, event)? == k::SPAWN {
                h.bind_callback(read::spawn(h, hooks)?, hooks)
                    .invoke(h, &[])?;
                health_changed(h, owner, read::frame(h, event)?)?;
            }
            Ok(())
        },
        |at| die(h, owner, V::num(at)).map(drop),
    )?;
    Ok(V::U)
}

pub(super) fn health_changed(h: &Heap, owner: V, frame: V) -> R {
    let life = h.fixed(owner, runtime::LIFECYCLE);
    if h.truth(h.fixed(life, lifecycle::AUTOMATIC_DEATH))
        && read::health(h, h.fixed(owner, runtime::VITALS))?.number() <= 0.0
    {
        die(h, owner, frame)?;
    }
    Ok(V::U)
}

pub(super) fn die(h: &Heap, owner: V, frame: V) -> R {
    let life = h.fixed(owner, runtime::LIFECYCLE);
    if h.truth(h.fixed(owner, runtime::DYING)) || alive(h, life)? == V::F {
        return Ok(V::U);
    }
    h.write_fixed(owner, runtime::DYING, V::T);
    let result = (|| {
        let vitals = h.fixed(owner, runtime::VITALS);
        let hooks = h.fixed(owner, runtime::HOOKS);
        let emit = |kind| {
            h.bind_callback(read::emit(h, hooks)?, hooks)
                .invoke(h, &[kind])
        };
        if read::health(h, vitals)?.number() != 0.0 {
            emit(k::BEFORE_SET_HP_DIRECTLY)?;
        }
        let previous = read::health(h, vitals)?;
        port::combat_vitals::set_health_to_zero(h, vitals, &[])?;
        if previous.number() != 0.0 {
            let cleared = read::health_cleared(h, hooks)?;
            if !cleared.is_nullish() {
                h.bind_callback(cleared, hooks).invoke(h, &[previous])?;
            }
        }
        // ownerHpZero 可观察到存活对象。死亡提交后才发布 ownerDead 并清理其关联实体和 Buff。
        emit(k::OWNER_HP_ZERO)?;
        confirm_death(h, life, frame, read::transition(h, hooks)?)?;
        emit(k::OWNER_DEAD)?;
        h.bind_callback(read::died(h, hooks)?, hooks)
            .invoke(h, &[])?;
        Ok(V::U)
    })();
    h.write_fixed(owner, runtime::DYING, V::F);
    result
}

pub(super) fn advance_all(h: &Heap, owner: V) -> R {
    let lives = h.fixed(owner, assembly::ENEMY_LIVES);
    let clock = h.fixed(owner, assembly::CLOCK);
    let mut cursor = h.local_iter(lives)?;
    while let Some((_, runtime)) = h.local_pair(&mut cursor)? {
        advance_frame(h, runtime, read::frame(h, clock)?)?;
    }
    Ok(V::U)
}

fn instances(h: &Heap, owner: V) -> R {
    read::enemy_instances(h, h.fixed(owner, assembly::OPTIONS))
}

pub(super) fn enemy_life(h: &Heap, owner: V, id: V) -> R {
    let runtime = h.map_value(h.fixed(owner, assembly::ENEMY_LIVES), id);
    if !runtime.is_nullish() {
        let life = h.fixed(runtime, runtime::LIFECYCLE);
        if !life.is_nullish() {
            return Ok(life);
        }
    }
    let external = h.map_value(instances(h, owner)?, id);
    if external.is_nullish() {
        Ok(V::U)
    } else {
        read::lifecycle(h, external)
    }
}

// 在场决定能否被选为主目标。离场敌人仍然存活，仍会推进自身状态与生命计时。
pub(super) fn enemy_present(h: &Heap, owner: V, id: V) -> R {
    let life = enemy_life(h, owner, id)?;
    if !life.is_nullish() {
        let present = read::present(h, life)?;
        if !present.is_nullish() {
            return Ok(present);
        }
    }
    h.table_call(instances(h, owner)?, "has", &[id])
}

pub(super) fn is_enemy_alive(h: &Heap, owner: V, id: V) -> R {
    if port::is_enemy_instance_id(h, &[id])? == V::T {
        let life = enemy_life(h, owner, id)?;
        if !h.truth(life) {
            return h.table_call(instances(h, owner)?, "has", &[id]);
        }
        if read::phase(h, read::runtime_state(h, life)?)? == k::UNSPAWNED {
            return Ok(V::F);
        }
        return Ok(V::bool(h.truth(read::alive(h, life)?)));
    }
    let target = port::runtime_target_from_entity_id(h, &[id])?;
    Ok(V::bool(
        assembly::query_entity_life_state(h, owner, &[target])? == k::ALIVE,
    ))
}
