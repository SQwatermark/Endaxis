//! 构造时解析固定调用目标。可变生命值、时钟值和技能状态留在其所属的运行时中。
use super::{frames_ports as port, *};
use crate::battle::{
    buffs::Deltas,
    dilation::AbilityTickDeltas,
    frame::{self, Buffs, Center, Enemy, Global, Inputs, Plan, Systems},
};
use crate::bindings::Operator;
use port::{call, combat_frame_pipeline as pipeline, combat_runtime_assembly as assembly, read};
use std::rc::Rc;

// 共享战斗时钟只在第一次装配时将 { frame } 换成原生状态，恢复时已有同一类型。
pub(super) fn bind(h: &Heap, owner: V) -> Result<(), V> {
    let state = h.fixed(owner, port::combat_clock::RUNTIME_STATE);
    if h.read(state, |d| matches!(d, Data::Clock(_))) {
        return Ok(());
    }
    let frame = read::frame(h, state)?;
    if !frame.is_num() || frame.number().fract() != 0. {
        return Err(h.error("combat clock requires an integer frame"));
    }
    h.write(state, |data| {
        *data = Data::Clock(frame::Clock {
            frame: frame.number(),
        })
    });
    Ok(())
}

#[inline]
pub(super) fn clock(h: &Heap, owner: V) -> frame::Clock {
    let state = h.fixed(owner, port::combat_clock::RUNTIME_STATE);
    h.read(state, |d| {
        let Data::Clock(c) = d else {
            unreachable!("combat clock")
        };
        *c
    })
}

pub(super) fn advance_clock(h: &Heap, owner: V) -> R {
    h.clock(h.fixed(owner, port::combat_clock::RUNTIME_STATE))?;
    Ok(V::U)
}

fn tick(h: &Heap, target: V) -> Result<Callback, V> {
    Ok(call::advance_frame(h, target)?.bind(h, target))
}
fn optional(h: &Heap, target: V) -> Result<Option<Callback>, V> {
    (!target.is_nullish()).then(|| tick(h, target)).transpose()
}
fn global(h: &Heap, target: V) -> Result<Global<Callback>, V> {
    let method = call::advance(h, target)?;
    Ok(if method.is_nullish() {
        Global::Fixed(tick(h, target)?)
    } else {
        Global::Scaled(method.bind(h, target))
    })
}

pub(super) fn container(h: &Heap, id: V) -> Option<V> {
    use port::buff_definition_operation_target as target;
    h.known_instance(id, target::LAYOUT)
        .then(|| h.fixed(id, target::CONTAINER))
}

pub(super) fn buff_ticks(h: &Heap, owner: V, scaled: bool) -> Result<Buffs<V, Callback>, V> {
    if let Some(id) = container(h, owner) {
        return Ok(Buffs::Container(id));
    }
    let method = call::advance_with_deltas(h, owner)?;
    let advance = if scaled && method.truth(h) {
        Global::Scaled(method.bind(h, owner))
    } else {
        Global::Fixed(tick(h, owner)?)
    };
    let recycle = call::recycle_finished_buffs(h, owner)?;
    let recycle = (!recycle.is_nullish()).then(|| recycle.bind(h, owner));
    Ok(Buffs::Call { advance, recycle })
}

pub(super) fn advance_buffs(h: &Heap, container: V, delta: AbilityTickDeltas) -> R {
    buffs::advance_container(
        h,
        container,
        Deltas::Scaled {
            global: delta.global_scaled_delta_seconds,
            local: delta.self_scaled_delta_seconds,
            combined: delta.global_and_self_scaled_delta_seconds,
        },
    )
}

pub(super) fn create(h: &Heap, owner: V, runtimes: V, life: V) -> R {
    let clock = h.fixed(owner, assembly::CLOCK);
    let time = h.fixed(owner, assembly::TIME_DILATION);
    let dilation = (!time.is_nullish()).then_some(time);
    let instances = read::enemy_instances(h, h.fixed(owner, assembly::OPTIONS))?;
    let mut enemies = Vec::with_capacity(h.collection_len(instances));
    let mut cursor = h.local_iter(instances)?;
    while let Some((_, instance)) = h.local_pair(&mut cursor)? {
        let buffs = read::buff_runtime(h, instance)?;
        let knock = read::knock_down(h, instance)?;
        let vitals = read::vitals_runtime(h, instance)?;
        let enemy = read::owner_id(h, buffs)?;
        let lifecycle = enemies::enemy_life(h, owner, enemy)?;
        enemies.push(Enemy {
            owner: enemy,
            life: (!lifecycle.is_nullish()).then_some(lifecycle),
            knock_down: if knock.is_nullish() {
                None
            } else {
                Some(call::advance(h, knock)?.bind(h, knock))
            },
            buffs: buff_ticks(h, buffs, dilation.is_some())?,
            vitals: (!vitals.is_nullish())
                .then(|| global(h, vitals))
                .transpose()?,
        });
    }
    // 中心状态按登记次序执行，技能系统按队伍次序执行，恢复分支后两者分别重建。
    let systems = h.fixed(owner, assembly::OPERATOR_SYSTEMS);
    let mut centers = Vec::with_capacity(h.collection_len(systems));
    let mut cursor = h.local_iter(systems)?;
    while let Some((operator, components)) = h.local_pair(&mut cursor)? {
        let ability = read::ability(h, components)?;
        centers.push(Center {
            operator,
            ability,
            state: read::runtime_state(h, ability)?,
            center: read::center(h, components)?,
        });
    }
    let operators = h
        .array_values(h.fixed(owner, assembly::OPERATOR_ORDER))
        .into_iter()
        .map(|id| {
            let ability = assembly::require_ability_system(h, owner, &[id])?;
            Ok(Operator {
                id,
                owner: ability,
                ability: abilities::plan(h, ability),
            })
        })
        .collect::<Result<Vec<_>, V>>()?;
    let resources = port::combat_resource_runtime::new(
        h,
        &[
            h.fixed(owner, assembly::RESOURCES),
            clock,
            h.fixed(owner, assembly::RECEIPT),
        ],
    )?;
    let archery = read::typhoea_archery_selection(h, h.fixed(owner, assembly::SHARED_STATE))?;
    let plan = Plan {
        clock: h.fixed(clock, port::combat_clock::RUNTIME_STATE),
        archery_registrations: read::registrations(h, archery)?,
        assembly: owner,
        update_lives: !life.is_nullish(),
        dilation,
        control: tick(h, h.fixed(owner, assembly::OPERATOR_CONTROL))?,
        enemies: enemies.into_boxed_slice(),
        resources,
        global_buffs: h.fixed(owner, assembly::GLOBAL_BUFFS),
        entities: h.fixed(owner, assembly::ABILITY_ENTITIES),
        projectiles: h.fixed(owner, assembly::PROJECTILE_LIFETIMES),
        combo_windows: h.fixed(owner, assembly::COMBO_WINDOWS),
        dash: h.fixed(owner, assembly::PLAYER_MULTI_DASH),
        centers: centers.into_boxed_slice(),
        operators: operators.into_boxed_slice(),
        frame_end: optional(h, read::frame_end_events(h, runtimes)?)?,
    };
    pipeline::new(h, &[clock, h.alloc(Data::FramePlan(Rc::new(plan)))])
}

fn tick_global_buffs(h: &Heap, owner: V, delta: f64) -> Result<(), V> {
    use port::global_buff_runtime as global;
    let state = h.fixed(owner, global::RUNTIME_STATE);
    let items = read::instances(h, state)?;
    if h.collection_len(items) == 0 {
        return Ok(());
    }
    let limit = read::next_instance_id(h, state)?.number();
    let mut cursor = h.local_iter(items)?;
    while let Some((_, instance)) = h.local_pair(&mut cursor)? {
        let id = read::instance_id(h, instance)?;
        if id.number() >= limit {
            break;
        }
        let remaining = read::remaining_duration(h, instance)?;
        if remaining == V::NULL {
            continue;
        }
        let next = remaining.number() - delta;
        port::write::remaining_duration(h, instance, V::num(next))?;
        if next <= 1e-8 {
            global::finish_instance(h, owner, &[id, port::keys::OTHER])?;
        }
    }
    Ok(())
}

impl Systems<V, Callback> for Heap {
    type Error = V;
    type Operator = Operator;
    type Admission = projectiles::Admission;
    fn clock(&self, id: V) -> Result<(), V> {
        self.write(id, |d| {
            let Data::Clock(clock) = d else {
                unreachable!("combat clock")
            };
            clock.advance();
        });
        Ok(())
    }
    fn callback(&self, cb: Callback) -> Result<(), V> {
        cb.invoke(self, &[]).map(drop)
    }
    fn continue_groups(&self, queue: V, phase: V) -> Result<(), V> {
        skill_inputs::apply(self, queue, phase).map(drop)
    }
    fn advance(&self, cb: Callback, delta: f64) -> Result<(), V> {
        cb.invoke(self, &[V::num(delta)]).map(drop)
    }
    fn enemy_life(&self, assembly: V) -> Result<(), V> {
        enemies::advance_all(self, assembly).map(drop)
    }
    fn archery(&self, assembly: V, registrations: V) -> Result<(), V> {
        if self.collection_len(registrations) == 0 {
            return Ok(());
        }
        assembly::advance_typhoea_archery(self, assembly, &[]).map(drop)
    }
    fn alive(&self, life: V) -> Result<bool, V> {
        Ok(enemies::alive(self, life)? == V::T)
    }
    fn resources(&self, id: V, seconds: f64) -> Result<(), V> {
        resources::advance(self, id, V::num(seconds)).map(drop)
    }
    fn global_buffs(&self, id: V, seconds: f64) -> Result<(), V> {
        tick_global_buffs(self, id, seconds)
    }
    fn combo_windows(&self, id: V, seconds: f64) -> Result<(), V> {
        control::advance_windows(self, id, seconds).map(drop)
    }
    fn dash(&self, id: V, frames: f64) -> Result<(), V> {
        control::dash::advance_frame(self, id, V::num(frames)).map(drop)
    }
    fn center(&self, center: &Center<V>, frames: f64) -> Result<(), V> {
        if self.truth(read::free_jump(self, center.state)?) {
            port::ability_system_runtime::advance_free_jump(
                self,
                center.ability,
                &[V::num(frame::INTERVAL * frames)],
            )?;
        }
        control::center::advance_frame(self, center.center, V::num(frames)).map(drop)
    }
    fn dilate(&self, id: V) -> Result<(), V> {
        dilation::advance_frame(self, id).map(drop)
    }
    fn global_scale(&self, id: V) -> Result<f64, V> {
        dilation::global_scale(self, id)
    }
    fn entity_scale(&self, id: V, enemy: V) -> Result<f64, V> {
        dilation::entity_scale(self, id, enemy)
    }
    fn enemy_buffs(&self, cb: Callback, id: V, enemy: V) -> Result<(), V> {
        let delta = dilation::get_ability_tick_deltas(self, id, enemy, V::num(frame::INTERVAL))?;
        cb.invoke(self, &[delta]).map(drop)
    }
    fn entities(&self, id: V) -> Result<(), V> {
        projectiles::advance_entities(self, id).map(drop)
    }
    fn projectiles(&self, id: V) -> Result<Self::Admission, V> {
        projectiles::advance_frame(self, id)?;
        projectiles::admit(self, id)
    }
    fn tick_container(&self, id: V, clock: Option<V>, enemy: V) -> Result<(), V> {
        match clock {
            Some(c) => advance_buffs(
                self,
                id,
                dilation::ability_deltas(self, c, enemy, frame::INTERVAL)?,
            ),
            None => buffs::advance_container(self, id, Deltas::Uniform(frame::INTERVAL)),
        }
        .map(drop)
    }
    fn recycle(&self, binding: Buffs<V, Callback>) -> Result<(), V> {
        match binding {
            Buffs::Container(id) => buffs::recycle_finished(self, id).map(drop),
            Buffs::Call {
                recycle: Some(cb), ..
            } => cb.invoke(self, &[]).map(drop),
            Buffs::Call { recycle: None, .. } => Ok(()),
        }
    }
    fn operator(&self, operator: &Operator, clock: Option<V>) -> Result<(), V> {
        abilities::advance_operator(self, operator, clock).map(drop)
    }
    fn projectile_abilities(&self, id: V, admitted: Self::Admission) -> Result<(), V> {
        projectiles::advance_admitted(self, id, admitted).map(drop)
    }
}

pub(super) fn needs_buttons(h: &Heap, owner: V) -> Result<bool, V> {
    let inputs = read::inputs(h, h.fixed(owner, assembly::STATE_GRAPH))?;
    let attack = read::recorded_attack(h, inputs)?;
    let slots = read::held_slot_buttons(h, inputs)?;
    Ok((!attack.is_nullish()
        && (!read::held_press_index(h, attack)?.is_nullish()
            || h.truth(read::pending(h, attack)?)))
        || (!slots.is_nullish() && h.collection_len(slots) != 0)
        || h.truth(read::pending_slot_skill(h, inputs)?))
}

// 连续组等待帧没有其他输入，复用装配时的提交端口，仍在本帧技能阶段检查能否接续。
pub(super) fn advance_continuation(h: &Heap, closure: V, owner: V, _: &[V]) -> R {
    assembly::require_initial_input_applied(h, owner, &[])?;
    assembly::require_live_inputs(h, owner, &[])?;
    let pipeline = h.fixed(owner, assembly::SIMULATION);
    let inputs = Inputs::Continuation {
        queue: h.capture(closure, 0),
        phase: h.fixed(owner, assembly::INPUT_EXECUTION),
    };
    plan(h, pipeline).advance(h, Some(&inputs))?;
    Ok(V::U)
}

// 空档仍然逐帧执行所有战斗系统。预输入或按住未结束时，还必须有每帧的按键解析。
pub(super) fn advance_empty(h: &Heap, assembly: V, count: f64) -> R {
    use port::combat_runtime_assembly as runtime;
    if count == 0. {
        return Ok(V::U);
    }
    runtime::require_initial_input_applied(h, assembly, &[])?;
    let pipeline = h.fixed(assembly, runtime::SIMULATION);
    if needs_buttons(h, assembly)? {
        let phases = runtime::live_frame_inputs(h, assembly, &[h.object(&[])])?;
        advance(h, pipeline, phases, count)
    } else {
        runtime::require_live_inputs(h, assembly, &[])?;
        run(h, pipeline, None, count)
    }
}

pub(super) fn advance(h: &Heap, owner: V, inputs: V, count: f64) -> R {
    run(h, owner, Some(inputs), count)
}

fn plan(h: &Heap, owner: V) -> Rc<crate::bindings::FramePlan> {
    h.read(h.fixed(owner, pipeline::SYSTEMS), |d| {
        let Data::FramePlan(plan) = d else {
            unreachable!("unbound frame pipeline")
        };
        Rc::clone(plan)
    })
}

fn run(h: &Heap, owner: V, inputs: Option<V>, count: f64) -> R {
    if count < 0. || count > 9007199254740991. || count.fract() != 0. {
        return Err(h.error("frame count must be a non-negative integer"));
    }
    if count == 0. {
        return Ok(V::U);
    }
    let plan = plan(h, owner);
    let phases = if let Some(inputs) = inputs {
        let control = read::control_inputs(h, inputs)?;
        Some(Inputs::Live {
            control: if h.truth(control) {
                h.bind_callback(control, inputs)
            } else {
                plan.control
            },
            skill: h.bind_callback(read::skill_inputs(h, inputs)?, inputs),
            events: h.bind_callback(read::external_events(h, inputs)?, inputs),
        })
    } else {
        None
    };
    for _ in 0..count as i64 {
        plan.advance(h, phases.as_ref())?;
    }
    Ok(V::U)
}
