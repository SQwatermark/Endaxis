//! TimeDilationRuntime 的字段与程序绑定。读取和更新同一批切面数据，
//! 只在当前调用中保留实例列表、曲线目录和时钟的句柄。
use super::{
    battle::dilation::{
        self as domain, AbilityTickDeltas, CurvePoint, EndReason, Frame, Lifetime, Scales, Scope,
        SelectedGlobal,
    },
    dilation_ports::{self as port, keys as k, read, time_dilation_runtime as runtime, write},
    *,
};

#[inline]
fn runtime_state(h: &Heap, owner: V) -> V {
    h.fixed(owner, runtime::RUNTIME_STATE)
}

pub(super) fn create(h: &Heap) -> R {
    let clocks = domain::Clocks {
        inheritance: h.collection_new("Map", &[])?,
        globals: h.array(Vec::new()),
        entities: h.array(Vec::new()),
        ignores: h.collection_new("Set", &[])?,
        next_instance: 0.,
        global_time: 0.,
        entity_times: h.collection_new("Map", &[])?,
    };
    Ok(h.alloc(Data::Clocks(Box::new(clocks))))
}

fn select(h: &Heap, globals: V) -> Result<SelectedGlobal<V>, V> {
    domain::select_global(
        (0..h.collection_len(globals)).map(|i| h.array_get(globals, i)),
        |item| {
            if let Some(scale) = h.read(item, |data| match data {
                Data::GlobalDilation(instance) => Some(instance.current_scale),
                _ => None,
            }) {
                return Ok(scale);
            }
            Ok(h.num(read::current_scale(h, item)?))
        },
    )
}

fn selected(h: &Heap, state: V) -> Result<SelectedGlobal<V>, V> {
    let globals = match h.read(state, |data| match data {
        Data::Clocks(c) => Some(c.globals),
        _ => None,
    }) {
        Some(globals) => globals,
        None => read::global_instances(h, state)?,
    };
    select(h, globals)
}

pub(super) fn select_active_global_time_dilation(h: &Heap, state: V) -> R {
    Ok(selected(h, state)?.instance.unwrap_or(V::U))
}

pub(crate) fn global_scale(h: &Heap, owner: V) -> Result<f64, V> {
    Ok(selected(h, runtime_state(h, owner))?.scale)
}

pub(super) fn current_global_scale(h: &Heap, owner: V) -> R {
    global_scale(h, owner).map(V::num)
}

pub(super) fn time(h: &Heap, owner: V) -> R {
    let state = runtime_state(h, owner);
    match h.read(state, |data| match data {
        Data::Clocks(c) => Some(V::num(c.global_time)),
        _ => None,
    }) {
        Some(value) => Ok(value),
        None => read::global_scaled_time(h, state),
    }
}

pub(super) fn get_entity_clock(h: &Heap, owner: V, id: V) -> R {
    let times = read::entity_scaled_times(h, runtime_state(h, owner))?;
    if h.map_entry(times, id).is_none() {
        h.table_call(times, "set", &[id, V::num(0.)])?;
    }
    // 与 TS getter 相同，捕获登记时的表和 ID，每次读取都以当前表值为准。
    let clock = h.object(&[]);
    let get = h.function(
        |h, f, times, _| Ok(h.map_value(times, h.capture(f, 0))),
        &[id],
        times,
    );
    h.method(clock, k::TIME, get, "get");
    Ok(clock)
}

struct State<'a> {
    h: &'a Heap,
    state: V,
    globals: V,
    entities: V,
    inheritance: V,
    ignores: V,
}

impl<'a> State<'a> {
    fn new(h: &'a Heap, state: V) -> Result<Self, V> {
        if let Some(bound) = h.read(state, |data| {
            let Data::Clocks(c) = data else { return None };
            Some(Self {
                h,
                state,
                globals: c.globals,
                entities: c.entities,
                inheritance: c.inheritance,
                ignores: c.ignores,
            })
        }) {
            return Ok(bound);
        }
        Ok(Self {
            h,
            state,
            globals: read::global_instances(h, state)?,
            entities: read::entity_instances(h, state)?,
            inheritance: read::entity_scale_inheritance(h, state)?,
            ignores: read::ignore_global_time_scale_entity_ids(h, state)?,
        })
    }

    fn local(&self, id: V) -> Result<f64, V> {
        let h = self.h;
        let binding = h.map_value(self.inheritance, id);
        let mut scale = if binding.is_nullish() {
            1.0
        } else if let Some(scale) = h.read(binding, |data| match data {
            Data::ScaleInheritance(binding) => Some(binding.inherited_scale),
            _ => None,
        }) {
            scale
        } else {
            h.num(read::inherited_scale(h, binding)?)
        };
        for i in 0..h.collection_len(self.entities) {
            let instance = h.array_get(self.entities, i);
            if let Some((owner, value)) = h.read(instance, |data| match data {
                Data::EntityDilation(entity) => Some((entity.entity_id, entity.current_scale)),
                _ => None,
            }) {
                if owner == id {
                    scale *= value;
                }
            } else if read::entity_id(h, instance)? == id {
                scale *= h.num(read::current_scale(h, instance)?);
            }
        }
        Ok(scale)
    }

    fn any_ignore_set(&self, matches: impl Fn(V) -> bool) -> Result<bool, V> {
        let h = self.h;
        if matches(self.ignores) {
            return Ok(true);
        }
        // 任意活动实例都能忽略指定干员，不限于本帧选中的全局实例。
        for i in 0..h.collection_len(self.globals) {
            let instance = h.array_get(self.globals, i);
            let ignored = h.inspect(instance, |o| match &o.data {
                Data::GlobalDilation(g) => Some(if g.active {
                    o.field(k::IGNORED_OPERATOR_IDS)
                } else {
                    None
                }),
                _ => None,
            });
            match ignored {
                Some(Some(ids)) if matches(ids) => return Ok(true),
                None if read::active(h, instance)? == V::T
                    && matches(read::ignored_operator_ids(h, instance)?) =>
                {
                    return Ok(true)
                }
                _ => {}
            }
        }
        Ok(false)
    }

    fn ignores(&self, id: V) -> Result<bool, V> {
        self.any_ignore_set(|ids| self.h.map_value(ids, id) != V::U)
    }

    fn scales(&self, id: V, global: f64) -> Result<Scales, V> {
        Ok(Scales {
            global,
            local: self.local(id)?,
            ignores_global: global != 1. && self.ignores(id)?,
        })
    }

    fn refresh(&self) -> Result<(), V> {
        let h = self.h;
        if h.collection_len(self.inheritance) == 0 {
            return Ok(());
        }
        let global = select(h, self.globals)?.scale;
        let mut cursor = h.local_iter(self.inheritance)?;
        // 登记顺序即通知顺序。每个来源的本地值都要读上一个绑定刚写回的结果。
        while let Some((id, binding)) = h.local_pair(&mut cursor)? {
            let entry = h.read(binding, |data| match data {
                Data::ScaleInheritance(b) => Some(**b),
                _ => None,
            });
            let source = match entry {
                Some(b) => b.source_id,
                None => read::source_id(h, binding)?,
            };
            let ignores = self.ignores(source)?;
            let ignored = match entry {
                Some(b) => b.source_ignores_global,
                None => read::source_ignores_global(h, binding)? == V::T,
            };
            if ignores != ignored {
                write::source_ignores_global(h, binding, V::bool(ignores))?;
                h.table_call(self.ignores, if ignores { "add" } else { "delete" }, &[id])?;
            }
            let local = self.local(source)?;
            let current = Scales {
                global,
                local,
                ignores_global: ignores,
            }
            .entity();
            let previous = match entry {
                Some(b) => b.source_final_scale,
                None => h.num(read::source_final_scale(h, binding)?),
            };
            if domain::source_scale_changed(previous, current) {
                if entry.is_some() {
                    h.write(binding, |data| {
                        let Data::ScaleInheritance(b) = data else {
                            unreachable!()
                        };
                        b.source_final_scale = current;
                        b.inherited_scale = local;
                    });
                } else {
                    write::source_final_scale(h, binding, V::num(current))?;
                    write::inherited_scale(h, binding, V::num(local))?;
                }
            }
        }
        Ok(())
    }

    fn accumulate(&self, seconds: f64, global: f64) -> Result<(), V> {
        let h = self.h;
        let times = match h.write(self.state, |data| {
            let Data::Clocks(c) = data else { return None };
            c.global_time += seconds * global;
            Some(c.entity_times)
        }) {
            Some(times) => times,
            None => {
                let previous = h.num(read::global_scaled_time(h, self.state)?);
                write::global_scaled_time(h, self.state, V::num(previous + seconds * global))?;
                read::entity_scaled_times(h, self.state)?
            }
        };
        if h.collection_len(times) == 0 {
            return Ok(());
        }
        if h.collection_len(self.entities) == 0
            && h.collection_len(self.inheritance) == 0
            && (global == 1. || !self.any_ignore_set(|ids| h.collection_len(ids) != 0)?)
        {
            let delta = seconds * domain::nonnegative(global);
            h.update_map_values(times, |value| V::num(value.number() + delta));
            return Ok(());
        }
        let mut cursor = h.local_iter(times)?;
        while let Some((id, time)) = h.local_pair(&mut cursor)? {
            let scale = self.scales(id, global)?.entity();
            h.table_call(times, "set", &[id, V::num(h.num(time) + seconds * scale)])?;
        }
        Ok(())
    }
}

pub(super) fn refresh_inherited_entity_scales(h: &Heap, state: V) -> R {
    State::new(h, state)?.refresh()?;
    Ok(V::U)
}

pub(super) fn local_time_scale(h: &Heap, state: V, id: V) -> R {
    State::new(h, state)?.local(id).map(V::num)
}

pub(super) fn entity_ignores_global_time_scale(h: &Heap, state: V, id: V) -> R {
    State::new(h, state)?.ignores(id).map(V::bool)
}

pub(super) fn entity_time_scale(h: &Heap, state: V, id: V, global: V, local: V) -> R {
    let state = State::new(h, state)?;
    let global = if global == V::U {
        select(h, state.globals)?.scale
    } else {
        h.num(global)
    };
    let local = if local == V::U {
        state.local(id)?
    } else {
        h.num(local)
    };
    Ok(V::num(
        Scales {
            global,
            local,
            ignores_global: state.ignores(id)?,
        }
        .entity(),
    ))
}

pub(crate) fn entity_scale(h: &Heap, owner: V, id: V) -> Result<f64, V> {
    let state = State::new(h, runtime_state(h, owner))?;
    Ok(state.scales(id, select(h, state.globals)?.scale)?.entity())
}

pub(super) fn get_entity_scale(h: &Heap, owner: V, id: V) -> R {
    entity_scale(h, owner, id).map(V::num)
}

pub(super) use get_entity_scale as get_operator_scale;

enum Tick {
    Uniform(f64),
    Scaled(AbilityTickDeltas),
}

fn resolve_tick(h: &Heap, owner: V, id: V, raw: f64) -> Result<Tick, V> {
    if !raw.is_finite() || raw < 0.0 {
        return Err(h.error("raw delta seconds must be a non-negative finite number"));
    }
    let state = State::new(h, runtime_state(h, owner))?;
    let selected = select(h, state.globals)?;
    let local = state.local(id)?;
    if selected.scale == 1.0 && local == 1.0 {
        return Ok(Tick::Uniform(raw));
    }
    let scales = Scales {
        global: selected.scale,
        local,
        ignores_global: selected.scale != 1. && state.ignores(id)?,
    };
    let cooldown = if let Some(instance) = selected.instance {
        if let Some(apply) = h.inspect(instance, |o| {
            let Data::GlobalDilation(g) = &o.data else {
                return None;
            };
            Some(
                o.field(k::INFLUENCE_SKILL_COOLDOWN_SECONDS)
                    .is_some_and(|s| s.is_num() && g.elapsed_seconds <= s.number()),
            )
        }) {
            apply
        } else {
            let influence = read::influence_skill_cooldown_seconds(h, instance)?;
            influence != V::U && h.num(read::elapsed_seconds(h, instance)?) <= h.num(influence)
        }
    } else {
        false
    };
    Ok(Tick::Scaled(AbilityTickDeltas::scaled(
        raw, scales, cooldown,
    )))
}

pub(crate) fn ability_deltas(h: &Heap, owner: V, id: V, raw: f64) -> Result<AbilityTickDeltas, V> {
    Ok(match resolve_tick(h, owner, id, raw)? {
        Tick::Uniform(value) => AbilityTickDeltas::uniform(value),
        Tick::Scaled(values) => values,
    })
}

pub(crate) fn get_ability_tick_deltas(h: &Heap, owner: V, id: V, raw: V) -> R {
    let seconds = if raw.is_num() { raw.number() } else { f64::NAN };
    match resolve_tick(h, owner, id, seconds)? {
        // 正常帧沿用 TS 冻结并共享的 NORMAL_FRAME 对象。
        Tick::Uniform(_) => port::uniform_ability_tick_deltas(h, &[raw]),
        Tick::Scaled(d) => Ok(h.record(
            ABILITY_TICK_DELTAS_LAYOUT,
            &[
                V::num(d.default_delta_seconds),
                V::num(d.global_scaled_delta_seconds),
                V::num(d.self_scaled_delta_seconds),
                V::num(d.global_and_self_scaled_delta_seconds),
                V::num(d.skill_cooldown_delta_seconds),
            ],
        )),
    }
}

fn timing(h: &Heap, instance: V) -> Result<Lifetime, V> {
    Ok(Lifetime {
        duration: h.num(read::duration_seconds(h, instance)?),
        elapsed: h.num(read::elapsed_seconds(h, instance)?),
    })
}

fn curve_value(h: &Heap, curves: V, id: V, progress: f64) -> Result<f64, V> {
    let curve = if id.is_num() && id.number() == id.number() as usize as f64 {
        h.array_get(curves, id.number() as usize)
    } else {
        h.get(curves, id)?
    };
    // 已编译内联曲线只读数值段；其他来源保留函数接收者和同步回调。
    if curve.is_ref() {
        let value = h.read(curve, |data| match data {
            Data::Function(_, _, bound) if bound.is_ref() => h.read(*bound, |d| match d {
                Data::ScaleCurve(curve) => Some(curve.evaluate(progress)),
                _ => None,
            }),
            _ => None,
        });
        if let Some(value) = value {
            return Ok(value);
        }
    }
    Ok(h.num(h.call(curve, curves, &[V::num(progress)])?))
}

fn tick(
    h: &Heap,
    scope: Scope,
    curves: V,
    instance: V,
    seconds: f64,
    global: f64,
    check_active: bool,
) -> Result<bool, V> {
    if !instance.is_ref() {
        return Err(h.error("Missing time dilation instance"));
    }
    let native = h.inspect(instance, |o| match &o.data {
        Data::GlobalDilation(g) => Some((
            g.active,
            Lifetime {
                duration: g.duration_seconds,
                elapsed: g.elapsed_seconds,
            },
            o.field(k::CONSTANT_SCALE).unwrap_or(V::U),
            o.field(k::CURVE_ID).unwrap_or(V::U),
        )),
        Data::EntityDilation(e) => Some((
            e.active,
            Lifetime {
                duration: e.duration_seconds,
                elapsed: e.elapsed_seconds,
            },
            V::U,
            V::num(e.curve_id),
        )),
        _ => None,
    });
    if let Some((active, lifetime, constant, id)) = native {
        if check_active && (!active || !lifetime.valid()) {
            return Ok(false);
        }
        let scale = domain::nonnegative(if constant.is_nullish() {
            curve_value(h, curves, id, lifetime.progress())?
        } else {
            h.num(constant)
        });
        // 回调可能已改变 elapsedSeconds 或移除原实例。与 TS 一样，写回本次持有的实例。
        h.write(instance, |data| match data {
            Data::GlobalDilation(g) => {
                g.current_scale = scale;
                g.active = true;
                g.elapsed_seconds += seconds;
            }
            Data::EntityDilation(e) => {
                e.current_scale = scale;
                e.active = true;
                e.elapsed_seconds += if e.lifetime_uses_global_scale {
                    seconds * global
                } else {
                    seconds
                };
            }
            _ => unreachable!(),
        });
        return Ok(true);
    }
    // 独立调用 advanceTimeDilation 可以传入普通的 TimeDilationState。
    if check_active && (read::active(h, instance)? != V::T || !timing(h, instance)?.valid()) {
        return Ok(false);
    }
    let constant = if scope == Scope::Global {
        read::constant_scale(h, instance)?
    } else {
        V::U
    };
    let scale = if constant.is_nullish() {
        curve_value(
            h,
            curves,
            read::curve_id(h, instance)?,
            timing(h, instance)?.progress(),
        )?
    } else {
        h.num(constant)
    };
    write::current_scale(h, instance, V::num(domain::nonnegative(scale)))?;
    write::active(h, instance, V::T)?;
    // 曲线可同步调用宿主，累加时必须读取回调之后的实例时间。
    let previous = h.num(read::elapsed_seconds(h, instance)?);
    let delta = if scope == Scope::Entity && read::lifetime_uses_global_scale(h, instance)? == V::T
    {
        seconds * global
    } else {
        seconds
    };
    write::elapsed_seconds(h, instance, V::num(previous + delta))?;
    Ok(true)
}

pub(super) fn tick_global_time_dilation(h: &Heap, curves: V, instance: V, seconds: V) -> R {
    tick(
        h,
        Scope::Global,
        curves,
        instance,
        h.num(seconds),
        1.0,
        false,
    )?;
    Ok(V::U)
}

pub(super) fn tick_entity_time_dilation(
    h: &Heap,
    curves: V,
    instance: V,
    seconds: V,
    global: V,
) -> R {
    tick(
        h,
        Scope::Entity,
        curves,
        instance,
        h.num(seconds),
        h.num(global),
        false,
    )?;
    Ok(V::U)
}

struct Runtime<'a> {
    state: State<'a>,
    curves: V,
    observer: V,
}

impl<'a> Runtime<'a> {
    fn new(h: &'a Heap, owner: V) -> Result<Self, V> {
        Ok(Self::with_state(
            owner,
            State::new(h, runtime_state(h, owner))?,
        ))
    }

    fn with_state(owner: V, state: State<'a>) -> Self {
        let h = state.h;
        let programs = h.fixed(owner, runtime::PROGRAMS);
        Self {
            state,
            curves: h.fixed(programs, port::program_index::VALUES),
            observer: h.fixed(owner, runtime::OBSERVER),
        }
    }

    fn list(&self, scope: Scope) -> V {
        match scope {
            Scope::Global => self.state.globals,
            Scope::Entity => self.state.entities,
        }
    }

    fn insert(&self, scope: Scope, candidate: V, ignore_slot: bool) -> R {
        let h = self.state.h;
        for index in (0..self.count(scope)).rev() {
            let current = self.instance(scope, index);
            if scope == Scope::Entity
                && (read::entity_id(h, current)? != read::entity_id(h, candidate)? || ignore_slot)
            {
                continue;
            }
            if read::slot(h, current)? != read::slot(h, candidate)? {
                continue;
            }
            if h.num(read::priority(h, current)?) > h.num(read::priority(h, candidate)?) {
                return Ok(V::F);
            }
            let removed = self.remove(scope, index);
            self.notify_ended(scope, removed, EndReason::Replaced)?;
        }
        h.array_set(self.list(scope), self.count(scope), candidate)?;
        Ok(V::T)
    }
}

impl Frame for Runtime<'_> {
    type Instance = V;
    type Error = V;
    fn global_scale(&self) -> Result<f64, V> {
        Ok(select(self.state.h, self.state.globals)?.scale)
    }
    fn count(&self, scope: Scope) -> usize {
        self.state.h.collection_len(self.list(scope))
    }
    fn instance(&self, scope: Scope, index: usize) -> V {
        self.state.h.array_get(self.list(scope), index)
    }
    fn tick_if_active(
        &self,
        scope: Scope,
        instance: V,
        seconds: f64,
        global: f64,
    ) -> Result<bool, V> {
        tick(
            self.state.h,
            scope,
            self.curves,
            instance,
            seconds,
            global,
            true,
        )
    }
    fn refresh_inherited(&self) -> Result<(), V> {
        self.state.refresh()
    }
    fn remove(&self, scope: Scope, index: usize) -> V {
        self.state.h.write(self.list(scope), |data| {
            let Data::Collection(Collection::Array(items)) = data else {
                unreachable!()
            };
            items.remove(index)
        })
    }
    fn notify_ended(&self, scope: Scope, instance: V, reason: EndReason) -> Result<(), V> {
        let h = self.state.h;
        let callback = port::call::ended(h, self.observer)?;
        if callback.is_nullish() {
            return Ok(());
        }
        let snapshot = port::snapshot_instance(h, &[instance])?;
        let reason = match reason {
            EndReason::Natural => k::NATURAL,
            EndReason::Replaced => k::REPLACED,
            EndReason::Stopped => k::STOPPED,
        };
        match scope {
            Scope::Global => callback.invoke(h, self.observer, &[k::GLOBAL, snapshot, reason])?,
            Scope::Entity => callback.invoke(
                h,
                self.observer,
                &[k::ENTITY, snapshot, reason, read::entity_id(h, instance)?],
            )?,
        };
        Ok(())
    }
    fn accumulate_clocks(&self, seconds: f64, global: f64) -> Result<(), V> {
        self.state.accumulate(seconds, global)
    }
}

pub(super) fn try_add_global(h: &Heap, owner: V, candidate: V) -> R {
    Runtime::new(h, owner)?.insert(Scope::Global, candidate, false)
}

pub(super) fn try_add_entity(h: &Heap, owner: V, candidate: V, ignore: V) -> R {
    Runtime::new(h, owner)?.insert(Scope::Entity, candidate, ignore == V::T)
}

pub(super) fn stop(h: &Heap, owner: V, id: V) -> R {
    let host = Runtime::new(h, owner)?;
    for scope in [Scope::Entity, Scope::Global] {
        for i in 0..host.count(scope) {
            let instance = host.instance(scope, i);
            if !h.eq(read::id(h, instance)?, id) {
                continue;
            }
            let removed = host.remove(scope, i);
            host.refresh_inherited()?;
            host.notify_ended(scope, removed, EndReason::Stopped)?;
            return Ok(V::U);
        }
    }
    Ok(V::U)
}

pub(super) fn advance_time_dilation(h: &Heap, state: V, curves: V, observer: V) -> R {
    let host = Runtime {
        state: State::new(h, state)?,
        curves,
        observer,
    };
    domain::advance(&host, combat_frame_interval(h))?;
    Ok(V::U)
}

pub(crate) fn advance_frame(h: &Heap, owner: V) -> R {
    let state = State::new(h, runtime_state(h, owner))?;
    let seconds = combat_frame_interval(h);
    if h.collection_len(state.entities) == 0 && h.collection_len(state.globals) == 0 {
        state.accumulate(seconds, 1.)?;
    } else {
        domain::advance(&Runtime::with_state(owner, state), seconds)?;
    }
    Ok(V::U)
}

fn point(h: &Heap, key: V, outgoing: bool) -> Result<CurvePoint, V> {
    let mode = h.int(read::weighted_mode(h, key)?);
    let (tangent, weight) = if outgoing {
        (
            read::out_tangent(h, key)?,
            if mode & 2 != 0 {
                h.num(read::out_weight(h, key)?)
            } else {
                1.0 / 3.0
            },
        )
    } else {
        (
            read::in_tangent(h, key)?,
            if mode & 1 != 0 {
                h.num(read::in_weight(h, key)?)
            } else {
                1.0 / 3.0
            },
        )
    };
    Ok(CurvePoint {
        time: h.num(read::time(h, key)?),
        value: h.num(read::value(h, key)?),
        tangent: if tangent.is_num() {
            tangent.number()
        } else {
            f64::NAN
        },
        weight,
    })
}

pub(super) fn compile_time_scale_curve(h: &Heap, keys: V) -> R {
    port::validate_keys(h, &[keys])?;
    let count = h.collection_len(keys);
    let mut left = point(h, h.array_get(keys, 0), true)?;
    let mut curve = domain::Curve::new(left, count);
    for i in 1..count {
        let key = h.array_get(keys, i);
        curve.push(left, point(h, key, false)?);
        if i + 1 < count {
            left = point(h, key, true)?;
        }
    }
    // 程序仍以函数身份注册。切面只复制编号，和普通 TimeScaleCurve 共用目录。
    let program = h.alloc(Data::ScaleCurve(Box::new(curve)));
    Ok(h.function(
        |h, _, program, args| {
            let time = h.num(arg(args, 0));
            h.read(program, |data| {
                let Data::ScaleCurve(curve) = data else {
                    unreachable!()
                };
                Ok(V::num(curve.evaluate(time)))
            })
        },
        &[],
        program,
    ))
}

pub(super) fn evaluate_segment(h: &Heap, left: V, right: V, time: V) -> R {
    Ok(V::num(domain::evaluate_segment(
        point(h, left, true)?,
        point(h, right, false)?,
        h.num(time),
    )))
}

pub(super) fn evaluate_time_scale_curve(h: &Heap, keys: V, time: V) -> R {
    let len = h.collection_len(keys);
    if len == 0 {
        return Err(h.error("time-scale curve contains no keys"));
    }
    let mut left = h.array_get(keys, 0);
    if h.num(time) <= h.num(read::time(h, left)?) {
        return read::value(h, left);
    }
    let last = h.array_get(keys, len - 1);
    if h.num(time) >= h.num(read::time(h, last)?) {
        return read::value(h, last);
    }
    for i in 1..len {
        let right = h.array_get(keys, i);
        if h.num(time) <= h.num(read::time(h, right)?) {
            return evaluate_segment(h, left, right, time);
        }
        left = right;
    }
    read::value(h, last)
}
