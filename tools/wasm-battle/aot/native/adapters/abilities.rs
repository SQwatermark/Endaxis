//! 施放对象、冷却账本和通知目标在能力系统装配时绑定一次。每帧只遍历对应组的活跃实例。
use super::{abilities_ports as port, *};
use crate::battle::{
    abilities::{Deltas, Host, Registry, State, Status},
    dilation::AbilityTickDeltas,
    frame::{Buffs, Global, Systems, FPS, INTERVAL},
    skills::CastUpdate,
};
use crate::bindings::{AbilityPlan, Cooldown, Instance, Observer, Operator, Skill};
use crate::heap::ValueMap;
use port::{ability_system_runtime as system, call, keys as k, read};
use std::{cell::RefCell, rc::Rc};

pub(super) fn create(h: &Heap) -> R {
    let state = State {
        skill_slot_replacements: h.collection_new("Map", &[])?,
        player_action_mode_activations: h.collection_new("Map", &[])?,
        before_cast_starts: h.collection_new("Map", &[])?,
        operable_boundaries: port::create_skill_operable_boundary_state(h, &[])?,
        native_skill_type_by_skill_id: h.collection_new("Map", &[])?,
        skill_slot_groups: h.collection_new("Map", &[])?,
        active_player_action_mode_by_layer: h.collection_new("Map", &[])?,
        player_action_mode_layer_order: h.array(Vec::new()),
        buff_basic_attack_mappings: h.collection_new("Map", &[])?,
        ..Default::default()
    };
    Ok(h.alloc(Data::Ability(Box::new(state))))
}

fn current<T>(h: &Heap, state: V, f: impl FnOnce(&State<V>) -> T) -> T {
    h.read(state, |d| {
        let Data::Ability(ability) = d else {
            unreachable!("ability state")
        };
        f(ability)
    })
}

fn optional(h: &Heap, owner: V, f: V) -> Option<Callback> {
    (!f.is_nullish()).then(|| h.bind_callback(f, owner))
}

fn get_plan(h: &Heap, owner: V) -> Option<Rc<AbilityPlan>> {
    let value = h.fixed(owner, system::SKILL_TICK_PLAN);
    if !value.is_ref() {
        return None;
    }
    h.read(value, |d| match d {
        Data::AbilityPlan(plan) => Some(Rc::clone(plan)),
        _ => None,
    })
}

pub(super) fn plan(h: &Heap, owner: V) -> Rc<AbilityPlan> {
    get_plan(h, owner).expect("ability plan bound at construction")
}

// 构造器在登记每个初始技能时调用 register。空技能列表也需要推进 Buff 和控制状态。
pub(super) fn bind(h: &Heap, owner: V) -> Result<(), V> {
    if get_plan(h, owner).is_some() {
        return Ok(());
    }
    let source = h.fixed(owner, system::SKILL_TICK_PLAN);
    let mut cooldowns = Vec::new();
    let groups = if source == V::U {
        None
    } else {
        let mut groups = ValueMap::default();
        for (id, entry) in h.collection_entries(source) {
            groups.insert(id, cooldowns.len());
            let cb = optional(h, entry, read::advance_cooldown(h, entry)?);
            cooldowns.push(cb.map(Cooldown::Other));
        }
        Some(groups)
    };
    let bindings = h.fixed(owner, system::BINDINGS);
    let runtime = read::buff_runtime(h, bindings)?;
    let buffs = (!runtime.is_nullish())
        .then(|| frames::buff_ticks(h, runtime, true))
        .transpose()?;
    let state = h.fixed(owner, system::RUNTIME_STATE);
    let observer = optional(h, bindings, read::resolve_actual_frame(h, bindings)?);
    let observer = if let Some(frame) = observer {
        Some(Observer {
            pending: read::pending_by_cast_id(h, current(h, state, |s| s.operable_boundaries))?,
            frame,
            reached: h.bind_callback(
                read::on_skill_operable_boundary_reached(h, bindings)?,
                bindings,
            ),
        })
    } else {
        None
    };
    let actions = read::action_runtime(h, bindings)?;
    let skills = Registry::new(groups.as_ref().map(|m| m.len()));
    for (group, clock) in cooldowns.into_iter().enumerate() {
        if let Some(clock) = clock {
            skills.bind_clock(group, clock);
        }
    }
    let plan = AbilityPlan {
        state,
        slots: h.fixed(owner, system::SKILL_SLOTS),
        instances: h.fixed(owner, system::INSTANCES_BY_KEY),
        skills,
        groups,
        orders: RefCell::new(ValueMap::default()),
        deltas: h.bind_callback(h.fixed(owner, system::RESOLVE_TICK_DELTAS), owner),
        buffs,
        observer,
        changed: optional(h, bindings, read::on_current_skill_changed(h, bindings)?),
        actions: if actions.is_nullish() {
            None
        } else {
            Some(call::advance_frame(h, actions)?.bind(h, actions))
        },
    };
    h.write_fixed(
        owner,
        system::SKILL_TICK_PLAN,
        h.alloc(Data::AbilityPlan(Rc::new(plan))),
    );
    Ok(())
}

/// 干员的冷却固定在定义上。即使暂时没有施放实例，也必须推进它的冷却。
pub(super) fn operator(h: &Heap, options: V) -> R {
    let operator = read::operator(h, options)?;
    let runtime = h.rest(read::runtime(h, options)?, &[])?;
    let buffs = read::buff_runtime(h, operator)?;
    let ready = optional(h, options, read::on_cooldown_ready(h, options)?);
    let mut definitions = Vec::new();
    let mut ticks = Vec::new();
    let mut clocks = Vec::new();
    for (id, binding) in h.collection_entries(read::cooldowns(h, operator)?) {
        let program = read::program(h, binding)?;
        definitions.push(program);
        ticks.push(h.object(&[(k::SKILL_ID, id)]));
        let ledger = read::cooldown(h, binding)?;
        // SkillCooldownState.timer 在创建或还原时确定，施放只改写内部时间。
        let timer = read::timer(h, read::runtime_state(h, ledger)?)?;
        if timer == V::U {
            continue;
        }
        let attribute = if read::skill_type(h, program)? == k::COMBO_SKILL && !buffs.is_nullish() {
            let get = call::get_attribute_value(h, buffs)?;
            (!get.is_nullish()).then(|| get.bind(h, buffs))
        } else {
            None
        };
        clocks.push((
            ticks.len() - 1,
            Cooldown::Ledger {
                id,
                timer,
                attribute,
                ready,
                operator,
            },
        ));
    }
    for (key, value) in [
        (k::BUFF_RUNTIME, buffs),
        (k::SKILLS, read::skills(h, options)?),
        (k::SKILL_DEFINITIONS, h.array(definitions)),
        (k::SKILL_TICK_PLAN, h.array(ticks)),
        (k::SKILL_SLOT_GROUPS, read::skill_slot_groups(h, operator)?),
        (
            k::PLAYER_ACTION_ROUTES,
            read::player_action_routes(h, operator)?,
        ),
        (
            k::PLAYER_ACTION_MODES,
            read::player_action_modes(h, operator)?,
        ),
        (k::ACTION_RUNTIME, read::action_runtime(h, operator)?),
    ] {
        h.define(runtime, key, value);
    }
    let ability = system::new(h, &[runtime, read::state(h, options)?])?;
    let index = plan(h, ability);
    for (group, clock) in clocks {
        index.skills.bind_clock(group, clock);
    }
    Ok(ability)
}

pub(super) fn register(h: &Heap, owner: V, id: V, order: usize) -> R {
    bind(h, owner)?;
    let index = plan(h, owner);
    let group = if let Some(groups) = &index.groups {
        let key = read::skill_id(h, id)?;
        *groups.get(&key).ok_or_else(|| {
            h.error(&format!(
                "skill '{}' is missing from tick plan",
                h.string(key)
            ))
        })?
    } else {
        0
    };
    let skill = if let Some(instance) = Instance::bind(h, id)? {
        Skill::Instance(instance)
    } else {
        let method = call::advance(h, id)?;
        let advance = if method.is_nullish() {
            Global::Fixed(call::advance_frame(h, id)?.bind(h, id))
        } else {
            Global::Scaled(method.bind(h, id))
        };
        Skill::Other { owner: id, advance }
    };
    let host = Frame { h, owner };
    let status = host.status(skill)?;
    let current_key = current(h, index.state, |s| s.current_skill_key);
    let active = status.casting
        || status.started
        || (index.groups.is_none() && host.cooling(skill)?)
        || current_key.is_some() && current_key == Some(port::ability_skill_key(h, &[id])?);
    // 恢复后或战斗中新登记的技能可能比装配计划更新，和其他字段一样登记这次写入。
    h.write(h.fixed(owner, system::SKILL_TICK_PLAN), |_| {
        let slot = index.skills.register(group, skill, active);
        debug_assert_eq!(slot, order);
        index.orders.borrow_mut().insert(id, slot);
    });
    Ok(V::U)
}

pub(super) fn activate(h: &Heap, owner: V, skill: V) -> R {
    let index = plan(h, owner);
    if let Some(&order) = index.orders.borrow().get(&skill) {
        index.skills.activate(order);
    }
    Ok(V::U)
}

struct Frame<'a> {
    h: &'a Heap,
    owner: V,
}

impl Host<Skill, Cooldown> for Frame<'_> {
    type Error = V;
    fn status(&self, skill: Skill) -> Result<Status, V> {
        let h = self.h;
        let (casting, started) = match skill {
            Skill::Instance(instance) => instance.status(h)?,
            Skill::Other { owner, .. } => (
                read::state(h, owner)? == k::CASTING,
                h.truth(read::started_in_current_frame(h, owner)?),
            ),
        };
        Ok(Status { casting, started })
    }
    fn cooling(&self, skill: Skill) -> Result<bool, V> {
        Ok(match skill {
            Skill::Instance(instance) => instance.cooling(self.h)?,
            Skill::Other { owner, .. } => {
                let cooldown = read::cooldown(self.h, owner)?;
                !cooldown.is_nullish() && read::ready(self.h, cooldown)? == V::F
            }
        })
    }
    fn advance_clock(&self, clock: Cooldown, seconds: f64) -> Result<(), V> {
        advance_cooldown(self.h, clock, seconds)
    }
    fn advance(&self, skill: Skill, delta: Deltas) -> Result<(), V> {
        match skill {
            Skill::Instance(instance) => instance.advance(self.h, delta.timeline, delta.cooldown),
            Skill::Other {
                advance: Global::Fixed(callback),
                ..
            } => callback.invoke(self.h, &[]),
            Skill::Other {
                advance: Global::Scaled(callback),
                ..
            } => callback.invoke(self.h, &[V::num(delta.timeline), V::num(delta.cooldown)]),
        }
        .map(drop)
    }
    fn boundary(&self, skill: Skill) -> Result<(), V> {
        if let Skill::Instance(s) = skill {
            if !s.may_reach_boundary(self.h)? {
                return Ok(());
            }
        }
        system::publish_runtime_operable_boundary(self.h, self.owner, &[skill.owner()]).map(drop)
    }
}

fn advance_cooldown(h: &Heap, cooldown: Cooldown, delta: f64) -> Result<(), V> {
    match cooldown {
        Cooldown::Other(callback) => {
            callback.invoke(h, &[V::num(delta)])?;
        }
        Cooldown::Ledger {
            id,
            timer,
            attribute,
            ready,
            operator,
        } => {
            if timers::read_timer(h, timer)?.ready() {
                return Ok(());
            }
            let scalar = match attribute {
                None => 1.,
                Some(cb) => {
                    let value = cb.invoke(h, &[k::COMBO_SKILL_COOLDOWN_RECOVERY_SCALAR])?;
                    if value.is_nullish() {
                        1.
                    } else if value.is_num() && value.number().is_finite() && value.number() >= 0. {
                        value.number()
                    } else {
                        return Err(h.error(&format!("combo skill cooldown recovery scalar of '{}' must be non-negative and finite, received {}",
                            h.string(read::operator_id(h,operator)?),h.string(value))));
                    }
                }
            };
            if timers::advance_timer(h, timer, delta * FPS * scalar)? {
                if let Some(cb) = ready {
                    cb.invoke(h, &[id])?;
                }
            }
        }
    }
    Ok(())
}

fn advance_plunge(h: &Heap, owner: V, state: V, seconds: V) -> Result<(), V> {
    if current(h, state, |s| s.plunging_attack.is_some()) {
        system::advance_plunging_attack(h, owner, &[seconds])?;
    }
    Ok(())
}

pub(super) fn advance_operator(h: &Heap, operator: &Operator, clock: Option<V>) -> R {
    let index = &operator.ability;
    let owner = operator.owner;
    let id = operator.id;
    if matches!(index.buffs, Some(Buffs::Call { .. })) {
        return advance(h, owner);
    }
    let deltas = match clock {
        Some(clock) => dilation::ability_deltas(h, clock, id, INTERVAL)?,
        None => AbilityTickDeltas::uniform(INTERVAL),
    };
    advance_bound(h, owner, index, deltas)
}

pub(super) fn advance_uniform(h: &Heap, owner: V, seconds: f64) -> R {
    let index = plan(h, owner);
    if matches!(index.buffs, Some(Buffs::Call { .. })) {
        return advance(h, owner);
    }
    advance_bound(h, owner, &index, AbilityTickDeltas::uniform(seconds))
}

fn advance_bound(h: &Heap, owner: V, index: &AbilityPlan, deltas: AbilityTickDeltas) -> R {
    advance_plunge(
        h,
        owner,
        index.state,
        V::num(deltas.self_scaled_delta_seconds),
    )?;
    if let Some(Buffs::Container(container)) = index.buffs {
        frames::advance_buffs(h, container, deltas)?;
    }
    advance_skills(
        h,
        owner,
        index,
        Deltas {
            timeline: deltas.self_scaled_delta_seconds,
            cooldown: deltas.skill_cooldown_delta_seconds,
        },
        deltas.global_scaled_delta_seconds,
    )
}

pub(super) fn advance(h: &Heap, owner: V) -> R {
    let index = plan(h, owner);
    let deltas = index.deltas.invoke(h, &[])?;
    let local = read::self_scaled_delta_seconds(h, deltas)?;
    advance_plunge(h, owner, index.state, local)?;
    match index.buffs {
        Some(Buffs::Container(container)) => buffs::tick_container(h, container, deltas)?,
        Some(Buffs::Call {
            advance: Global::Scaled(callback),
            ..
        }) => callback.invoke(h, &[deltas])?,
        Some(Buffs::Call {
            advance: Global::Fixed(callback),
            ..
        }) => callback.invoke(h, &[])?,
        None => V::U,
    };
    let delta = Deltas {
        timeline: h.num(local),
        cooldown: h.num(read::skill_cooldown_delta_seconds(h, deltas)?),
    };
    advance_skills(
        h,
        owner,
        &index,
        delta,
        h.num(read::global_scaled_delta_seconds(h, deltas)?),
    )
}

fn advance_boundaries(h: &Heap, observer: Observer, delta: f64) -> Result<(), V> {
    let pending = observer.pending;
    if h.collection_len(pending) == 0 {
        return Ok(());
    }
    let frame = observer.frame.invoke(h, &[])?;
    if !delta.is_finite() || delta < 0. {
        return Err(h.error("deltaFrames must be a non-negative finite number"));
    }
    if !frame.is_num() || frame.number().fract() != 0. {
        return Err(h.error("updateFrame must be an integer"));
    }
    if delta == 0. {
        return Ok(());
    }
    let mut reached = Vec::new();
    let mut cursor = h.local_iter(pending)?;
    while let Some((id, item)) = h.local_pair(&mut cursor)? {
        let start = read::actual_start_frame(h, item)?.number();
        if start >= frame.number() {
            continue;
        }
        let at = read::accumulated_frames(h, item)?.number() + delta;
        port::write::accumulated_frames(h, item, V::num(at))?;
        let duration = read::duration_frames(h, item)?;
        if at + 0.00001 < duration.number() {
            continue;
        }
        reached.push(h.freeze(port::rows::boundary(h, id, duration, frame)));
        h.table_call(pending, "delete", &[id])?;
    }
    // 先完成本帧的所有登记和移除。通知回调重新登记的技能属于下一帧。
    for fact in reached {
        observer.reached.invoke(h, &[fact])?;
    }
    Ok(())
}

fn advance_skills(h: &Heap, owner: V, index: &AbilityPlan, delta: Deltas, global: f64) -> R {
    let host = Frame { h, owner };
    index.skills.advance_all(&host, delta)?;
    let state = index.state;
    if let Some(observer) = index.observer {
        advance_boundaries(h, observer, delta.timeline * FPS)?;
    }
    let (key, previous) = current(h, state, |s| {
        (s.current_skill_key, s.combo_offset_recorded_skill_key)
    });
    if let Some(key) = key {
        let skill = h.map_value(index.instances, key);
        if skill == V::U {
            return Err(h.error(&format!(
                "missing ability skill binding '{}'",
                h.string(key)
            )));
        }
        let check_offset = previous != Some(key);
        let update = match skills::current_cast(h, skill, check_offset)? {
            Some(progress) => progress,
            None if read::state(h, skill)? != k::CASTING => CastUpdate::Clear,
            None if check_offset => CastUpdate::CheckCombo,
            None => CastUpdate::Keep,
        };
        match update {
            CastUpdate::Clear => {
                h.write(state, |d| {
                    let Data::Ability(s) = d else { unreachable!() };
                    s.current_skill_key = None;
                });
                if let Some(cb) = index.changed {
                    cb.invoke(h, &[V::NULL])?;
                }
            }
            CastUpdate::CheckCombo => {
                system::commit_combo_offset_target_at_record_frame(h, owner, &[])?;
            }
            CastUpdate::Keep => {}
        }
    }
    // 上面的回调可能重新启动技能、清掉连段或替换槽，所以只在对应阶段获取状态。
    if current(h, state, |s| s.combo_offset_modifier.is_some()) {
        system::advance_combo_offset(h, owner, &[V::num(global * FPS)])?;
    }
    control::advance_slots(h, index.slots, global)?;
    if current(h, state, |s| s.post_skill_cast_request.is_some()) {
        system::flush_post_skill_cast_request(h, owner, &[])?;
    }
    if let Some(binding) = index.buffs {
        h.recycle(binding)?;
    }
    if let Some(cb) = index.actions {
        cb.invoke(h, &[])?;
    }
    Ok(V::U)
}
