//! 只借用一次字段或集合元素，不能把堆借用带入技能执行、实体释放或重置回调。
//! 持久数据仍写在正式的实例和时间表上，切面恢复后重新读取当前分支的关系。
use super::super::battle::{buffs::Deltas, entities, frame::INTERVAL, projectiles as life};
use super::{projectile_layouts as layout, projectiles_ports as port};
use super::{Callback, Collection, Data, Heap, R, V};
use entities::{Entity, Expiry, Systems};
use life::{Host, Lifetime, Phase, Timeline};
use port::{
    call, combat_runtime_assembly as assembly, entity_skill_host_group as group, keys as k,
    logical_ability_entity_runtime as entity_runtime, projectile_lifecycle_runtime as runtime,
    read, write,
};
use std::rc::Rc;

type Plan = entities::Plan<V, Callback>;
type Binding = life::Binding<V, Callback>;

fn receiver(h: &Heap, callback: V) -> V {
    if !callback.is_ref() {
        return V::U;
    }
    h.read(callback, |data| match data {
        Data::Function(_, _, bound) => *bound,
        _ => V::U,
    })
}

// 两个目录的内置回调都由同一个 CombatRuntimeAssembly 闭包生成。绑定它的
// 目录和时钟，不在每个实体上重新解析回调。其他宿主仍按其提供的端口工作。
fn systems(h: &Heap, owner: V, hooks: V, clock: V, tick: V, recycle: V) -> Systems<V, Callback> {
    let root = receiver(h, tick);
    if h.known_instance(root, assembly::LAYOUT)
        && root == receiver(h, recycle)
        && (clock == V::U || root == receiver(h, clock))
    {
        return Systems::Assembly {
            targets: h.fixed(root, assembly::ABILITY_ENTITY_BUFFS),
            clock: h.fixed(root, assembly::TIME_DILATION),
        };
    }
    let bind = |value: V| (!value.is_nullish()).then(|| h.bind_callback(value, hooks));
    Systems::Hooks {
        clock: (!clock.is_nullish()).then(|| h.bind_callback(clock, owner)),
        tick: bind(tick),
        recycle: bind(recycle),
    }
}

pub(super) fn entity_plan(h: &Heap, owner: V, clock: V) -> R {
    let hooks = h.fixed(owner, entity_runtime::HOOKS);
    Ok(h.alloc(Data::EntityPlan(Rc::new(Plan {
        systems: systems(
            h,
            owner,
            hooks,
            clock,
            read::tick_buffs(h, hooks)?,
            read::recycle_buffs(h, hooks)?,
        ),
        released: None,
    }))))
}

pub(super) fn projectile_plan(h: &Heap, hooks: V) -> R {
    let field = |read: fn(&Heap, V) -> R| -> R {
        if hooks.is_nullish() {
            Ok(V::U)
        } else {
            read(h, hooks)
        }
    };
    let release = field(read::recycled)?;
    Ok(h.alloc(Data::EntityPlan(Rc::new(Plan {
        systems: systems(
            h,
            V::U,
            hooks,
            V::U,
            field(read::tick)?,
            field(read::recycle_finished)?,
        ),
        released: (!release.is_nullish()).then(|| h.bind_callback(release, hooks)),
    }))))
}

fn plan(h: &Heap, key: V) -> Rc<Plan> {
    h.read(key, |data| {
        let Data::EntityPlan(plan) = data else {
            unreachable!()
        };
        Rc::clone(plan)
    })
}

// 绑定时保存固定时间表。游标及累计时间始终从本分支的正式 schedule 访问。
fn schedule(h: &Heap, state: V) -> Result<life::Schedule, V> {
    let definition = read::definition(h, state)?;
    let callbacks = read::callbacks(h, definition)?;
    let count = h.collection_len(callbacks);
    let mut times = Vec::with_capacity(count);
    for i in 0..count {
        let frames = read::trigger_frames(h, h.array_get(callbacks, i))?;
        times.push(h.read(frames, |data| {
            let Data::Collection(Collection::Array(items)) = data else {
                unreachable!()
            };
            items.iter().map(|v| v.number()).collect()
        }));
    }
    Ok(life::Schedule {
        times,
        end: read::end_frame(h, definition)?.number(),
    })
}

// 正式发射与切面恢复都先返回一个可调用的入口。在登记宿主时取出该入口的
// 不可变输入，后续推进直接访问对应图；回调技能的 #host 仍按需惰性创建。
pub(super) fn callback_ports(h: &Heap, callbacks: V, clock: V, hit: V, queries: V) -> V {
    let dispatch = port::rows::dispatch(h, callbacks, clock, hit, queries);
    let invoke = h.function(
        |h, _, o, args| {
            invoke_scheduled(
                h,
                h.fixed(o, layout::CALLBACKS),
                h.fixed(o, layout::HIT),
                h.fixed(o, layout::QUERIES),
                args.first().copied().unwrap_or(V::U),
            )
        },
        &[],
        dispatch,
    );
    port::rows::callback_port(h, invoke)
}

fn bind_callbacks(h: &Heap, ports: V) -> Result<Host<V, Callback>, V> {
    let invoke = read::invoke_scheduled_callback(h, ports)?;
    let dispatch = receiver(h, invoke);
    if h.known_instance(dispatch, layout::DISPATCH) {
        return Ok(Host::Actions {
            callbacks: h
                .array_values(h.fixed(dispatch, layout::CALLBACKS))
                .into_boxed_slice(),
            clock: h.fixed(dispatch, layout::TIME_DILATION),
            hit: h.fixed(dispatch, layout::HIT),
            queries: h.fixed(dispatch, layout::QUERIES),
        });
    }
    let ability = read::ability_runtime(h, ports)?;
    Ok(Host::External {
        clock: h.bind_callback(read::resolve_tick_delta_seconds(h, ports)?, ports),
        invoke: h.truth(invoke).then(|| h.bind_callback(invoke, V::U)),
        advance: if ability.is_nullish() {
            None
        } else {
            Some(call::advance_frame(h, ability)?.bind(h, ability))
        },
        reset: h.bind_callback(read::before_reset(h, ports)?, ports),
    })
}

pub(super) fn bind_host(h: &Heap, owner: V, id: V, ports: V, registrations: V) -> R {
    let instance = h.map_value(read::instances(h, h.fixed(owner, runtime::STATE))?, id);
    let release = read::released(h, ports)?;
    let state = read::schedule(h, instance)?;
    let binding = Binding {
        runtime_id: port::logical_ability_entity_runtime_id(h, &[id])?,
        state,
        cursors: read::next_trigger_indices(h, state)?,
        host: bind_callbacks(h, ports)?,
        released: (!release.is_nullish()).then(|| h.bind_callback(release, ports)),
        schedule: schedule(h, state)?,
    };
    let handle = h.alloc(Data::ProjectileBinding(Rc::new(binding)));
    // 原有订阅和注销函数比较这个句柄的身份，也共用同一个登记集合。
    h.define(handle, k::RESET_REGISTRATIONS, registrations);
    Ok(handle)
}

fn host(h: &Heap, handle: V) -> Result<Rc<Binding>, V> {
    if handle == V::U {
        return Err(h.error("missing projectile host binding"));
    }
    Ok(h.read(handle, |data| {
        let Data::ProjectileBinding(binding) = data else {
            unreachable!()
        };
        Rc::clone(binding)
    }))
}

// 实体的 Buff 可能由本帧的回调首次创建或移除。每次只按实例号取当前容器。
pub(super) fn tick_entity_buffs(h: &Heap, owner: V, id: V) -> R {
    tick_target(
        h,
        h.fixed(owner, assembly::ABILITY_ENTITY_BUFFS),
        h.fixed(owner, assembly::TIME_DILATION),
        id,
        V::U,
    )
}

fn tick_target(h: &Heap, targets: V, clock: V, id: V, runtime_id: V) -> R {
    let target = h.map_value(targets, id);
    if target == V::U {
        return Ok(V::U);
    }
    let runtime_id = if runtime_id == V::U && !clock.is_nullish() {
        port::logical_ability_entity_runtime_id(h, &[id])?
    } else {
        runtime_id
    };
    if let Some(container) = super::frames::container(h, target) {
        if !clock.is_nullish() {
            let deltas = super::dilation::ability_deltas(h, clock, runtime_id, INTERVAL)?;
            return super::frames::advance_buffs(h, container, deltas);
        }
        return super::buffs::advance_container(h, container, Deltas::Uniform(INTERVAL));
    }
    let delta = if clock.is_nullish() {
        port::uniform_ability_tick_deltas(h, &[V::num(INTERVAL)])?
    } else {
        super::dilation::get_ability_tick_deltas(h, clock, runtime_id, V::num(INTERVAL))?
    };
    call::advance_with_deltas(h, target)?.invoke(h, target, &[delta])
}

pub(super) fn recycle_entity_buffs(h: &Heap, owner: V, id: V) -> R {
    recycle_target(h, h.fixed(owner, assembly::ABILITY_ENTITY_BUFFS), id)
}
fn recycle_target(h: &Heap, targets: V, id: V) -> R {
    let target = h.map_value(targets, id);
    if target.is_nullish() {
        return Ok(V::U);
    }
    if let Some(container) = super::frames::container(h, target) {
        return super::buffs::recycle_finished(h, container);
    }
    let action = call::recycle_finished_buffs(h, target)?;
    if !action.is_nullish() {
        action.invoke(h, target, &[])?;
    }
    Ok(V::U)
}

fn scaled_delta(h: &Heap, clock: V, runtime_id: V) -> Result<f64, V> {
    if clock.is_nullish() {
        Ok(INTERVAL)
    } else {
        Ok(INTERVAL * super::dilation::entity_scale(h, clock, runtime_id)?)
    }
}

impl entities::Plan<V, Callback> {
    fn tick(&self, h: &Heap, id: V, runtime_id: V, identity: V) -> Result<(), V> {
        match self.systems {
            Systems::Assembly { targets, clock } => {
                tick_target(h, targets, clock, id, runtime_id).map(drop)
            }
            Systems::Hooks {
                tick: Some(tick), ..
            } => tick.invoke(h, &[identity]).map(drop),
            _ => Ok(()),
        }
    }
    fn recycle(&self, h: &Heap, id: V, identity: V) -> Result<(), V> {
        match self.systems {
            Systems::Assembly { targets, .. } => recycle_target(h, targets, id).map(drop),
            Systems::Hooks {
                recycle: Some(recycle),
                ..
            } => recycle.invoke(h, &[identity]).map(drop),
            _ => Ok(()),
        }
    }
}

pub(super) fn advance_group(h: &Heap, owner: V, seconds: V) -> R {
    if !seconds.is_num() || !seconds.number().is_finite() || seconds.number() < 0.0 {
        return Err(range_error(
            h,
            "entity skill delta must be finite and non-negative",
        ));
    }
    h.write_fixed(owner, group::DELTA, seconds);
    // 注册新技能后原 ability 失效，始终由同一 getter 懒装配。
    let mut ability = h.fixed(owner, group::ABILITY);
    if ability.is_nullish() {
        ability = group::ability(h, owner, &[])?;
    }
    super::abilities::advance_uniform(h, ability, seconds.number())
}

pub(super) use advance_group as advance_group_callback;

// 帧内允许同时创建和回收对象。按进入阶段时的顺序保存引用，短列表不在堆上创建集合。
#[derive(Default)]
pub(crate) struct Admission {
    first: [V; 8],
    count: usize,
    rest: Vec<V>,
}

impl Admission {
    fn push(&mut self, value: V) {
        if self.count < self.first.len() {
            self.first[self.count] = value;
            self.count += 1;
        } else {
            self.rest.push(value);
        }
    }

    fn values(&self) -> impl Iterator<Item = V> + '_ {
        self.first[..self.count].iter().chain(&self.rest).copied()
    }

    fn snapshot(h: &Heap, map: V) -> Result<Self, V> {
        let mut result = Self::default();
        let mut cursor = h.local_iter(map)?;
        while let Some((_, value)) = h.local_pair(&mut cursor)? {
            result.push(value);
        }
        Ok(result)
    }
}

fn range_error(h: &Heap, message: &str) -> V {
    let error = h.error(message);
    h.define(error, k::NAME, k::RANGE_ERROR);
    error
}

// 发射时按声明顺序求值，不能先读 endFrame，也不能在恢复时重新读取黑板。
pub(super) fn resolve_schedule(h: &Heap, schedule: V, resolve: V) -> R {
    let evaluate = h.bind_callback(resolve, V::U);
    let callbacks = read::callbacks(h, schedule)?;
    let mut resolved = Vec::with_capacity(h.collection_len(callbacks));
    let mut collision = V::U;
    let mut block = V::U;
    let mut latest: f64 = -1.0;
    for index in 0..h.collection_len(callbacks) {
        let callback = h.array_get(callbacks, index);
        let inputs = read::trigger_frames(h, callback)?;
        let mut frames = Vec::with_capacity(h.collection_len(inputs));
        let mut previous = V::num(-1.0);
        for i in 0..h.collection_len(inputs) {
            let frame = evaluate.invoke(h, &[h.array_get(inputs, i)])?;
            let issue = port::projectile_frame_issue(h, &[frame, previous])?;
            if h.truth(issue) {
                return Err(h.error(&format!(
                    "projectile {}: {}",
                    h.string(read::event(h, callback)?),
                    h.string(issue)
                )));
            }
            frames.push(frame);
            previous = frame;
        }
        latest = latest.max(previous.number());
        let times = h.array(frames);
        let item = h.spread(h.object(&[]), callback)?;
        write::trigger_frames(h, item, times)?;
        if collision == V::U && read::hit_kind(h, item)? == k::COLLISION_OR_BLOCK {
            collision = times;
        }
        if block == V::U && read::event(h, item)? == k::BLOCK {
            block = times;
        }
        resolved.push(item);
    }
    if collision != V::U {
        let issue = port::projectile_collision_or_block_issue(h, &[collision, block])?;
        if h.truth(issue) {
            return Err(h.error(&h.string(issue)));
        }
    }
    let end = evaluate.invoke(h, &[read::end_frame(h, schedule)?])?;
    let issue = port::projectile_frame_issue(h, &[end])?;
    if h.truth(issue) {
        return Err(h.error(&format!("projectile endFrame: {}", h.string(issue))));
    }
    if latest > end.number() {
        return Err(h.error("projectile end frame precedes a scheduled callback"));
    }
    let result = h.spread(h.object(&[]), schedule)?;
    write::callbacks(h, result, h.array(resolved))?;
    write::end_frame(h, result, end)?;
    Ok(result)
}

pub(super) fn new_schedule(h: &Heap, definition: V, layout: u16) -> R {
    let count = h.collection_len(read::callbacks(h, definition)?);
    Ok(h.record(
        layout,
        &[definition, V::num(0.0), h.array(vec![V::num(0.0); count])],
    ))
}

pub(super) fn launch(h: &Heap, state: V, id: V, request: V, layout: u16) -> R {
    let blackboard = read::entity_blackboard(h, request)?;
    let blackboard = if blackboard.is_nullish() {
        port::create_action_blackboard_state(h, &[])?
    } else {
        blackboard
    };
    let definition = read::schedule(h, request)?;
    let (finish, delay) = life::launch_times(
        h.num(read::end_frame(h, definition)?),
        h.num(read::recycle_delay_seconds(h, request)?),
    )
    .map_err(|message| range_error(h, message))?;
    if !id.is_num()
        || id.number() <= 0.0
        || id.number() > 9_007_199_254_740_991.0
        || id.number().fract() != 0.0
    {
        return Err(range_error(
            h,
            "projectile AbilityEntity instance id must be a positive safe integer",
        ));
    }
    let map = read::instances(h, state)?;
    if h.map_value(map, id) != V::U {
        return Err(h.error(&format!(
            "duplicate projectile AbilityEntity instance id '{}'",
            h.string(id)
        )));
    }
    let schedule = port::create_projectile_schedule_state(h, &[definition])?;
    let callbacks = read::callbacks(h, request)?;
    let source = read::source(h, request)?;
    let instance = h.record(
        layout,
        &[
            read::faction(h, request)?,
            schedule,
            read::origin_cast_id(h, request)?,
            if callbacks.is_nullish() {
                h.array(Vec::new())
            } else {
                callbacks
            },
            read::hit_targets(h, request)?,
            blackboard,
            V::NULL,
            id,
            if source == V::U {
                V::HOLE
            } else {
                h.spread(h.object(&[]), source)?
            },
            k::ACTIVE,
            V::num(finish),
            V::num(delay),
            h.collection_new("Map", &[])?,
        ],
    );
    h.table_call(map, "set", &[id, instance])?;
    Ok(V::U)
}

struct Schedule<'a, A, I> {
    heap: &'a Heap,
    state: V,
    plan: &'a life::Schedule,
    cursors: V,
    active: A,
    invoke: I,
}

impl<A: Fn() -> Result<bool, V>, I: Fn(usize) -> R> Timeline for Schedule<'_, A, I> {
    type Error = V;

    fn elapsed(&self) -> Result<f64, V> {
        Ok(read::elapsed_frames(self.heap, self.state)?.number())
    }
    fn set_elapsed(&self, elapsed: f64) -> Result<(), V> {
        write::elapsed_frames(self.heap, self.state, V::num(elapsed)).map(drop)
    }
    fn active(&self) -> Result<bool, V> {
        (self.active)()
    }
    fn due(&self, elapsed: f64) -> Result<Option<usize>, V> {
        Ok(self.heap.read(self.cursors, |d| {
            let Data::Collection(Collection::Array(indices)) = d else {
                unreachable!()
            };
            self.plan.due(elapsed, |i| {
                indices
                    .get(i)
                    .map_or(usize::MAX, |value| value.number() as usize)
            })
        }))
    }
    fn consume(&self, index: usize) -> Result<(), V> {
        self.heap.write(self.cursors, |d| {
            let Data::Collection(Collection::Array(indices)) = d else {
                unreachable!()
            };
            indices[index] = V::num(indices[index].number() + 1.0);
        });
        Ok(())
    }
    fn invoke(&self, index: usize) -> Result<(), V> {
        (self.invoke)(index).map(drop)
    }
}

fn run_schedule(
    h: &Heap,
    state: V,
    cursors: V,
    plan: &life::Schedule,
    delta: f64,
    active: impl Fn() -> Result<bool, V>,
    invoke: impl Fn(usize) -> R,
) -> Result<(), V> {
    if !delta.is_finite() || delta < 0.0 {
        return Err(range_error(
            h,
            "projectile schedule delta must be non-negative and finite",
        ));
    }
    let timeline = Schedule {
        heap: h,
        state,
        plan,
        cursors,
        active,
        invoke,
    };
    life::advance_schedule(&timeline, delta)
}

pub(super) fn advance_schedule(h: &Heap, state: V, delta: V, active: V, invoke: V) -> R {
    let enabled = h.bind_callback(active, V::U);
    let callback = h.bind_callback(invoke, V::U);
    run_schedule(
        h,
        state,
        read::next_trigger_indices(h, state)?,
        &schedule(h, state)?,
        delta.number(),
        || enabled.invoke(h, &[]).map(|v| h.truth(v)),
        |index| callback.invoke(h, &[V::num(index as f64)]),
    )?;
    Ok(V::U)
}

fn finish(h: &Heap, instance: V) -> Result<(), V> {
    write::phase(h, instance, k::FINISHED)?;
    write::remaining_seconds(h, instance, read::recycle_delay_seconds(h, instance)?).map(drop)
}

pub(super) fn finish_by_action(h: &Heap, state: V, id: V) -> R {
    let instance = h.map_value(read::instances(h, state)?, id);
    if instance == V::U {
        return Ok(V::F);
    }
    let phase = read::phase(h, instance)?;
    if phase == k::ACTIVE {
        finish(h, instance)?;
    }
    Ok(V::bool(phase != k::RESET))
}

pub(super) fn start_schedule(h: &Heap, runtime: V, id: V, binding: V) -> R {
    let instance = h.map_value(read::instances(h, h.fixed(runtime, runtime::STATE))?, id);
    if instance == V::U {
        return Err(h.error("scheduled projectile no longer exists"));
    }
    let plan = host(h, binding)?;
    if matches!(plan.host, Host::External { invoke: None, .. }) && !plan.schedule.times.is_empty() {
        return Err(h.error("scheduled projectile has no callback binding"));
    }
    run_schedule(
        h,
        plan.state,
        plan.cursors,
        &plan.schedule,
        0.0,
        || Ok(read::phase(h, instance)? == k::ACTIVE),
        |index| plan.invoke(h, id, index),
    )?;
    if read::phase(h, instance)? == k::ACTIVE && plan.schedule.end == 0.0 {
        finish(h, instance)?;
    }
    Ok(V::U)
}

// 直接逐项读取已绑定的回调。命中先筛选后调用，只有真正调用过的目标才会挡掉 block。
pub(super) fn invoke_scheduled(h: &Heap, callbacks: V, hit: V, queries: V, index: V) -> R {
    invoke_entries(h, &h.array_values(callbacks), hit, queries, index)
}
fn invoke_entries(h: &Heap, callbacks: &[V], hit: V, queries: V, index: V) -> R {
    let callback = callbacks
        .get(index.number() as usize)
        .copied()
        .unwrap_or(V::U);
    if callback == V::HOLE || !h.truth(callback) {
        return Err(h.error(&format!(
            "unknown projectile callback index {}",
            h.string(index)
        )));
    }
    let state = h.fixed(callback, port::projectile_callback_runtime::RUNTIME_STATE);
    let event = read::event(h, state)?;
    if event == k::BLOCK && !hit.is_nullish() && h.truth(read::block_on_miss(h, hit)?) {
        for &other in callbacks {
            if other == V::HOLE {
                continue;
            }
            let saved = h.fixed(other, port::projectile_callback_runtime::RUNTIME_STATE);
            if read::event(h, saved)? == k::HIT && read::input_target(h, saved)? != V::U {
                return Ok(V::U);
            }
        }
    }
    if event != k::HIT {
        return port::projectile_callback_runtime::invoke(h, callback, &[]);
    }
    if !h.truth(hit) {
        return Err(h.error("scheduled hit requires target binding"));
    }
    let mut targets = read::targets(h, hit)?;
    if targets.is_nullish() && !queries.is_nullish() {
        let resolve = call::resolve_targets(h, queries)?;
        if !resolve.is_nullish() {
            targets = resolve.invoke(h, queries, &[])?;
        }
    }
    if !h.truth(targets) {
        return Err(h.error("projectile collision requires target resolution"));
    }
    // 每个目标同步调用一次，前一次命中可以改变下一个目标的可命中状态。
    let mut cursor = h.local_iter(targets)?;
    while let Some(target) = h.local_next(&mut cursor)? {
        if read::kind(h, target)? != k::SPATIAL_POINT && !queries.is_nullish() {
            let can_hit = call::can_hit(h, queries)?;
            if !can_hit.is_nullish() && can_hit.invoke(h, queries, &[target])? == V::F {
                continue;
            }
        }
        let allowed = read::only_hit_targets(h, hit)?;
        if allowed != V::U {
            let id = port::runtime_target_entity_id(h, &[target])?;
            if id == V::U {
                continue;
            }
            let mut matched = false;
            for i in 0..h.collection_len(allowed) {
                if port::runtime_target_entity_id(h, &[h.array_get(allowed, i)])? == id {
                    matched = true;
                    break;
                }
            }
            if !matched {
                continue;
            }
        }
        let filter = read::hit_tag_filter(h, hit)?;
        if h.truth(filter) {
            if queries.is_nullish() {
                return Err(h.error("projectile hit filtering requires target tags"));
            }
            let matches = call::matches_tags(h, queries)?;
            if !matches.truth(h) {
                return Err(h.error("projectile hit filtering requires target tags"));
            }
            if !h.truth(matches.invoke(h, queries, &[target, filter])?) {
                continue;
            }
        }
        port::projectile_callback_runtime::invoke(h, callback, &[target])?;
    }
    Ok(V::U)
}

pub(super) fn advance_callbacks(h: &Heap, resolve: V, callbacks: V) -> R {
    let delta = h.call(resolve, V::U, &[])?;
    if delta != V::NULL {
        advance_hosts(h, &h.array_values(callbacks), delta)?;
    }
    Ok(V::U)
}

fn advance_hosts(h: &Heap, callbacks: &[V], delta: V) -> R {
    for &callback in callbacks {
        if callback == V::HOLE {
            continue;
        }
        let host = h.fixed(callback, port::projectile_callback_runtime::HOST);
        if !host.is_nullish() {
            call::advance(h, host)?.invoke(h, host, &[delta])?;
        }
    }
    Ok(V::U)
}

pub(super) fn before_reset(h: &Heap, callbacks: V) -> R {
    end_hosts(h, &h.array_values(callbacks))
}
fn end_hosts(h: &Heap, callbacks: &[V]) -> R {
    for &callback in callbacks {
        if callback == V::HOLE {
            continue;
        }
        let host = h.fixed(callback, port::projectile_callback_runtime::HOST);
        if !host.is_nullish() {
            call::end(h, host)?.invoke(h, host, &[])?;
        }
    }
    Ok(V::U)
}

impl life::Binding<V, Callback> {
    fn delta(&self, h: &Heap) -> Result<Option<f64>, V> {
        match self.host {
            Host::Actions { clock, .. } => scaled_delta(h, clock, self.runtime_id).map(Some),
            Host::External { clock, .. } => {
                let delta = clock.invoke(h, &[])?;
                Ok((delta != V::NULL).then(|| h.num(delta)))
            }
        }
    }

    fn invoke(&self, h: &Heap, id: V, index: usize) -> R {
        let index = V::num(index as f64);
        match self.host {
            Host::Actions {
                ref callbacks,
                hit,
                queries,
                ..
            } => invoke_entries(h, callbacks, hit, queries, index),
            Host::External {
                invoke: Some(invoke),
                ..
            } => invoke.invoke(h, &[index]),
            Host::External { invoke: None, .. } => Err(h.error(&format!(
                "projectile {} has no scheduled callback binding",
                h.string(id)
            ))),
        }
    }

    fn advance_ability(&self, h: &Heap) -> R {
        match self.host {
            Host::Actions {
                clock,
                ref callbacks,
                ..
            } => {
                // Buff 已经推进，可能在本帧改变了倍率，不复用生命周期阶段的 delta。
                let seconds = scaled_delta(h, clock, self.runtime_id)?;
                advance_hosts(h, callbacks, V::num(seconds))
            }
            Host::External {
                advance: Some(advance),
                ..
            } => advance.invoke(h, &[]),
            Host::External { advance: None, .. } => Ok(V::U),
        }
    }
}

struct Directory<'a> {
    heap: &'a Heap,
    instances: V,
    bindings: V,
    reset_handlers: V,
    buffs: Rc<Plan>,
}

impl<'a> Directory<'a> {
    fn new(h: &'a Heap, owner: V) -> Result<Self, V> {
        runtime::require_relations(h, owner, &[])?;
        Ok(Self {
            heap: h,
            instances: read::instances(h, h.fixed(owner, runtime::STATE))?,
            bindings: h.fixed(owner, runtime::BINDINGS),
            reset_handlers: h.fixed(owner, runtime::RESET_HANDLERS),
            buffs: plan(h, h.fixed(owner, runtime::BUFF_LIFECYCLE)),
        })
    }

    fn advance_ability(&self, id: V) -> Result<(), V> {
        let h = self.heap;
        let instance = h.map_value(self.instances, id);
        if instance == V::U || read::phase(h, instance)? == k::RESET {
            return Ok(());
        }
        self.buffs.tick(h, id, V::U, id)?;
        let binding = host(h, h.map_value(self.bindings, id))?;
        binding.advance_ability(h)?;
        self.buffs.recycle(h, id, id)
    }
}

struct Projectile<'a> {
    directory: &'a Directory<'a>,
    instance: V,
    id: V,
    binding: Rc<Binding>,
}

impl Lifetime for Projectile<'_> {
    type Error = V;

    fn phase(&self) -> Result<Phase, V> {
        let h = self.directory.heap;
        match read::phase(h, self.instance)? {
            k::ACTIVE => Ok(Phase::Active),
            k::FINISHED => Ok(Phase::Finished),
            k::MARKED => Ok(Phase::Marked),
            k::RESET => Ok(Phase::Reset),
            _ => Err(h.error("unknown projectile phase")),
        }
    }

    fn delta(&self) -> Result<Option<f64>, V> {
        self.binding.delta(self.directory.heap)
    }

    fn invalid_delta(&self) -> V {
        range_error(
            self.directory.heap,
            "projectile Tick delta must be non-negative and finite",
        )
    }

    fn run_schedule(&self, delta: f64) -> Result<bool, V> {
        let h = self.directory.heap;
        let schedule = self.binding.state;
        run_schedule(
            h,
            schedule,
            self.binding.cursors,
            &self.binding.schedule,
            delta,
            || Ok(self.phase()? == Phase::Active),
            |index| self.binding.invoke(h, self.id, index),
        )?;
        Ok(read::elapsed_frames(h, schedule)?.number() >= self.binding.schedule.end)
    }

    fn finish(&self) -> Result<(), V> {
        finish(self.directory.heap, self.instance)
    }
    fn remaining(&self) -> Result<f64, V> {
        Ok(read::remaining_seconds(self.directory.heap, self.instance)?.number())
    }
    fn set_remaining(&self, remaining: f64) -> Result<(), V> {
        write::remaining_seconds(self.directory.heap, self.instance, V::num(remaining)).map(drop)
    }
    fn mark(&self) -> Result<(), V> {
        write::phase(self.directory.heap, self.instance, k::MARKED).map(drop)
    }
    fn before_reset(&self) -> Result<(), V> {
        let h = self.directory.heap;
        match self.binding.host {
            Host::Actions { ref callbacks, .. } => end_hosts(h, callbacks).map(drop),
            Host::External { reset, .. } => reset.invoke(h, &[]).map(drop),
        }
    }
    fn reset(&self) -> Result<(), V> {
        write::phase(self.directory.heap, self.instance, k::RESET).map(drop)
    }

    fn notify(&self) -> Result<(), V> {
        // 所有函数必须在第一条通知前解析，避免通知中注销后续监听造成漏调。
        let h = self.directory.heap;
        let mut handlers = Admission::default();
        let mut cursor = h.local_iter(read::reset_listeners(h, self.instance)?)?;
        while let Some((_, id)) = h.local_pair(&mut cursor)? {
            handlers.push(h.map_value(self.directory.reset_handlers, id));
        }
        for callback in handlers.values() {
            h.bind_callback(callback, V::U).invoke(h, &[])?;
        }
        Ok(())
    }

    fn release(&self) -> Result<(), V> {
        let h = self.directory.heap;
        h.table_call(read::reset_listeners(h, self.instance)?, "clear", &[])?;
        h.delete(self.instance, k::SOURCE);
        let buffs = read::buffs(h, self.instance)?;
        if buffs.is_nullish() || h.collection_len(read::instances(h, buffs)?) == 0 {
            h.table_call(self.directory.instances, "delete", &[self.id])?;
        }
        if let Some(recycled) = self.directory.buffs.released {
            recycled.invoke(h, &[self.id])?;
        }
        if let Some(released) = self.binding.released {
            released.invoke(h, &[])?;
        }
        let binding = h.map_value(self.directory.bindings, self.id);
        let mut cursor = h.local_iter(read::reset_registrations(h, binding)?)?;
        while let Some(id) = h.local_next(&mut cursor)? {
            h.table_call(self.directory.reset_handlers, "delete", &[id])?;
        }
        h.table_call(self.directory.bindings, "delete", &[self.id])?;
        Ok(())
    }
}

pub(super) fn advance_frame(h: &Heap, owner: V) -> R {
    let directory = Directory::new(h, owner)?;
    if h.collection_len(directory.instances) == 0 {
        return Ok(V::U);
    }
    let admitted = Admission::snapshot(h, directory.instances)?;
    for instance in admitted.values() {
        // reset 的实例可以继续持有 Buff，但已经没有宿主绑定。
        if read::phase(h, instance)? == k::RESET {
            continue;
        }
        let id = read::instance_id(h, instance)?;
        life::advance(&Projectile {
            directory: &directory,
            instance,
            id,
            binding: host(h, h.map_value(directory.bindings, id))?,
        })?;
    }
    Ok(V::U)
}

// 原生帧管线直接传递 Rust 快照。此阶段禁止保存切面，非 null 只充当重入保护。
// 为独立调用 beginAbilityFrame 的路径保留正式的 admittedAbilities 数组。
pub(super) fn admit(h: &Heap, owner: V) -> Result<Admission, V> {
    runtime::require_relations(h, owner, &[])?;
    let state = h.fixed(owner, runtime::STATE);
    if read::admitted_abilities(h, state)? != V::NULL {
        return Err(h.error("projectile ability phase has not finished"));
    }
    let instances = read::instances(h, state)?;
    let mut admitted = Admission::default();
    if h.collection_len(instances) != 0 {
        let mut cursor = h.local_iter(instances)?;
        while let Some((_, instance)) = h.local_pair(&mut cursor)? {
            if read::phase(h, instance)? != k::RESET {
                admitted.push(read::instance_id(h, instance)?);
            }
        }
    }
    write::admitted_abilities(h, state, V::U)?;
    Ok(admitted)
}

fn tick_admitted(h: &Heap, state: V, directory: Directory<'_>, ids: impl Iterator<Item = V>) -> R {
    let result = (|| {
        for id in ids {
            directory.advance_ability(id)?;
        }
        Ok(V::U)
    })();
    write::admitted_abilities(h, state, V::NULL)?;
    result
}

pub(super) fn advance_admitted(h: &Heap, owner: V, admitted: Admission) -> R {
    let directory = Directory::new(h, owner)?;
    let state = h.fixed(owner, runtime::STATE);
    tick_admitted(h, state, directory, admitted.values())
}

pub(super) fn begin_ability_frame(h: &Heap, owner: V) -> R {
    let admitted = admit(h, owner)?;
    write::admitted_abilities(
        h,
        h.fixed(owner, runtime::STATE),
        h.array(admitted.values().collect()),
    )?;
    Ok(V::U)
}

pub(super) fn advance_ability_frame(h: &Heap, owner: V) -> R {
    let directory = Directory::new(h, owner)?;
    let state = h.fixed(owner, runtime::STATE);
    let admitted = read::admitted_abilities(h, state)?;
    if admitted.is_nullish() {
        return Err(h.error("projectile ability phase must be captured first"));
    }
    let ids = (0..h.collection_len(admitted)).map(|i| h.array_get(admitted, i));
    tick_admitted(h, state, directory, ids)
}

struct LogicalEntity<'a> {
    heap: &'a Heap,
    owner: V,
    directory: V,
    plan: &'a Plan,
    identity: V,
    markers: V,
    group: V,
    children: V,
    runtime_id: V,
    state: V,
    id: V,
}

impl Entity for LogicalEntity<'_> {
    type Error = V;

    fn present(&self) -> bool {
        self.heap.map_value(self.directory, self.id) != V::U
    }
    fn pending(&self) -> Result<bool, V> {
        Ok(self
            .heap
            .truth(read::pending_release(self.heap, self.state)?))
    }
    fn delta(&self) -> Result<f64, V> {
        match self.plan.systems {
            Systems::Assembly { clock, .. } => scaled_delta(self.heap, clock, self.runtime_id),
            Systems::Hooks {
                clock: Some(resolve),
                ..
            } => resolve.invoke(self.heap, &[self.identity]).map(V::number),
            Systems::Hooks { clock: None, .. } => Ok(INTERVAL),
        }
    }
    fn invalid_delta(&self, release: bool) -> V {
        range_error(
            self.heap,
            if release {
                "AbilityEntity release delta must be a non-negative finite number"
            } else {
                "AbilityEntity delta must be a non-negative finite number"
            },
        )
    }
    fn release_time(&self) -> Result<(f64, f64), V> {
        let h = self.heap;
        let elapsed = read::pending_release_elapsed_seconds(h, self.state)?.number();
        let delay = read::death_release_delay_seconds(h, read::definition(h, self.state)?)?;
        Ok((
            elapsed,
            if delay.is_nullish() {
                0.0
            } else {
                delay.number()
            },
        ))
    }
    fn set_release_elapsed(&self, seconds: f64) -> Result<(), V> {
        write::pending_release_elapsed_seconds(self.heap, self.state, V::num(seconds)).map(drop)
    }
    fn advance_clock(&self, seconds: f64) -> Result<(), V> {
        let h = self.heap;
        let elapsed = read::elapsed_duration_seconds(h, self.state)?.number() + seconds;
        write::elapsed_duration_seconds(h, self.state, V::num(elapsed)).map(drop)
    }
    fn sweep(&self) -> Result<(), V> {
        let markers = self
            .heap
            .fixed(self.markers, port::timed_marker_container::RUNTIME_STATE);
        if self.heap.collection_len(read::entries(self.heap, markers)?) == 0 {
            return Ok(());
        }
        port::timed_marker_container::sweep(self.heap, self.markers, &[]).map(drop)
    }
    fn remaining(&self) -> Result<Option<f64>, V> {
        let remaining = read::remaining_duration_seconds(self.heap, self.state)?;
        Ok((remaining != V::NULL).then(|| remaining.number()))
    }
    fn set_remaining(&self, seconds: f64) -> Result<(), V> {
        write::remaining_duration_seconds(self.heap, self.state, V::num(seconds)).map(drop)
    }
    fn finish(&self, reason: Expiry) -> Result<(), V> {
        let h = self.heap;
        let reason = match reason {
            Expiry::PendingRelease => {
                let saved = read::pending_release_reason(h, self.state)?;
                if saved.is_nullish() {
                    k::EXPLICIT
                } else {
                    saved
                }
            }
            Expiry::Duration => k::DURATION_EXPIRED,
        };
        let target = port::rows::entity_target(h, k::ABILITY_ENTITY, self.id);
        entity_runtime::finish(h, self.owner, &[target, reason]).map(drop)
    }
    fn tick_buffs(&self) -> Result<(), V> {
        self.plan
            .tick(self.heap, self.id, self.runtime_id, self.identity)
    }
    fn advance_skill_group(&self, delta: f64) -> Result<bool, V> {
        let h = self.heap;
        if h.collection_len(h.fixed(self.group, group::SKILLS)) == 0 {
            return Ok(false);
        }
        advance_group(h, self.group, V::num(delta))?;
        Ok(true)
    }
    fn advance_child(&self, index: usize, delta: f64) -> Result<bool, V> {
        let h = self.heap;
        if index >= h.collection_len(self.children) {
            return Ok(false);
        }
        let child = h.array_get(self.children, index);
        port::call::advance(h, child)?.invoke(h, child, &[V::num(delta)])?;
        Ok(true)
    }
    fn recycle_buffs(&self) -> Result<(), V> {
        self.plan.recycle(self.heap, self.id, self.identity)
    }
}

pub(super) fn advance_entities(h: &Heap, owner: V) -> R {
    let directory = h.fixed(owner, entity_runtime::INSTANCES);
    if h.collection_len(directory) == 0 {
        return Ok(V::U);
    }
    let admitted = Admission::snapshot(h, directory)?;
    let plan = plan(h, h.fixed(owner, entity_runtime::RESOLVE_DELTA_SECONDS));
    for instance in admitted.values() {
        // #bindInstance 固定生成这几个只读句柄，子技能列表和状态对象本身仍是当前分支的。
        let (state, identity, markers, group, children) = h.read(instance, |data| {
            let Data::Record(layout::INSTANCE, fields) = data else {
                unreachable!()
            };
            (
                fields[layout::STATE],
                fields[layout::IDENTITY],
                fields[layout::TIMED_MARKERS],
                fields[layout::SKILL_HOSTS],
                fields[layout::CHILD_RUNTIMES],
            )
        });
        entities::advance(&LogicalEntity {
            heap: h,
            owner,
            directory,
            plan: &plan,
            identity,
            markers,
            group,
            children,
            runtime_id: h.fixed(markers, port::timed_marker_container::OWNER_ID),
            state,
            id: read::instance_id(h, state)?,
        })?;
    }
    Ok(V::U)
}
