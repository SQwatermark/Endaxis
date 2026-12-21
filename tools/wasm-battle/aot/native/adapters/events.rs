//! 订阅编号、恢复引用和帧末队列都保存在正式的战斗数据图里。
//! 运行时直接按编号读取当前分支的处理函数，快照和动作目标只活到同步派发返回。
use super::event_tables as table;
use super::events_ports::{
    self as port, ability_event_dispatcher as dispatcher, action_blackboard, call,
    combo_skill_condition_runtime as combo, keys as k, read, runtime_target_context as targets,
    standard_player_damage_environment as environment, write,
};
use crate::battle::events::{self as rules, Endpoint, Phase, Stage};
use crate::{Callback, Collection, Data, Heap, R, V};

#[path = "events_conditions.rs"]
mod conditions;
pub(super) use conditions::{create_modifier_condition_runtime, evaluate, execute};

fn phase(value: V) -> Option<Phase> {
    match value {
        k::CALLBACK => Some(Phase::Callback),
        k::ACTION => Some(Phase::Action),
        k::SKILL => Some(Phase::Skill),
        k::COMBO => Some(Phase::Combo),
        _ => None,
    }
}

fn registry(h: &Heap, phases: V, stage: Phase) -> R {
    if let Some(map) = h.checked_field(phases, table::PHASES, stage as usize) {
        return Ok(map);
    }
    match stage {
        Phase::Callback => read::callback(h, phases),
        Phase::Action => read::action(h, phases),
        Phase::Skill => read::skill(h, phases),
        Phase::Combo => read::combo(h, phases),
    }
}

fn directory(h: &Heap, state: V, name: V) -> Result<(Phase, V), V> {
    let stage = phase(name).ok_or_else(|| h.error("Invalid ability event phase"))?;
    Ok((stage, registry(h, read::phases(h, state)?, stage)?))
}

fn count(h: &Heap, entries: V) -> usize {
    if entries.is_nullish() {
        0
    } else {
        h.collection_len(entries)
    }
}

pub(super) fn register_ability_event(
    h: &Heap,
    state: V,
    event: V,
    name: V,
    handler: V,
    priority: V,
) -> R {
    let priority = if priority == V::U {
        V::num(0.0)
    } else {
        priority
    };
    if !priority.is_num() || priority.number().fract() != 0.0 {
        let err = h.error("ability event action priority must be an integer");
        h.define(err, k::NAME, k::TYPE_ERROR);
        return Err(err);
    }
    let id = read::next_registration_id(h, state)?;
    write::next_registration_id(h, state, V::num(id.number() + 1.0))?;
    let (stage, map) = directory(h, state, name)?;
    let entries = h.map_value(map, event);
    let len = count(h, entries);
    let entry = h.record(table::SUBSCRIPTION, &[id, handler, priority]);
    if len == 0 {
        h.table_call(map, "set", &[event, h.array(vec![entry])])?;
    } else {
        let index = rules::insertion(stage, len, priority.number(), |i| {
            read::priority(h, h.array_get(entries, i)).map(V::number)
        })?;
        h.write(entries, |data| {
            let Data::Collection(Collection::Array(items)) = data else {
                unreachable!()
            };
            items.insert(index, entry);
        });
    }
    Ok(id)
}

fn locate(h: &Heap, entries: V, id: V) -> Result<Option<(usize, V)>, V> {
    for i in 0..count(h, entries) {
        let entry = h.array_get(entries, i);
        if h.eq(read::id(h, entry)?, id) {
            return Ok(Some((i, entry)));
        }
    }
    Ok(None)
}

pub(super) fn unregister_ability_event(h: &Heap, state: V, event: V, name: V, id: V) -> R {
    let (_, map) = directory(h, state, name)?;
    let entries = h.map_value(map, event);
    if let Some((i, _)) = locate(h, entries, id)? {
        let empty = h.write(entries, |data| {
            let Data::Collection(Collection::Array(items)) = data else {
                unreachable!()
            };
            items.remove(i);
            items.is_empty()
        });
        if empty {
            h.table_call(map, "delete", &[event])?;
        }
    }
    Ok(V::U)
}

pub(super) fn subscribe(h: &Heap, owner: V, request: V, handler: V, saved: V) -> R {
    let event = read::event(h, request)?;
    let phase = read::phase(h, request)?;
    let priority = read::priority(h, request)?;
    if h.truth(saved) {
        let saved_phase = read::phase(h, saved)?;
        if saved_phase != phase {
            return Err(h.error(&format!(
                "saved event subscription phase '{}' does not match '{}'",
                h.string(saved_phase),
                h.string(phase),
            )));
        }
        return bind_subscription_for(h, owner, event, saved, handler);
    }
    let state = h.fixed(owner, dispatcher::STATE);
    let handler_id = read::next_registration_id(h, state)?;
    let id = register_ability_event(h, state, event, phase, handler_id, priority)?;
    let reference = h.record(table::REFERENCE, &[state, event, phase, id]);
    attach(h, owner, reference, handler, handler_id)
}

pub(super) fn bind_subscription_for(h: &Heap, owner: V, event: V, reference: V, handler: V) -> R {
    let saved = read::event(h, reference)?;
    if saved != event {
        return Err(h.error(&format!(
            "ability event subscription belongs to '{}', expected '{}'",
            h.string(saved),
            h.string(event),
        )));
    }
    bind_subscription(h, owner, reference, handler)
}

pub(super) fn bind_subscription(h: &Heap, owner: V, reference: V, handler: V) -> R {
    let state = h.fixed(owner, dispatcher::STATE);
    if read::state(h, reference)? != state {
        return Err(h.error("ability event subscription belongs to another state"));
    }
    let event = read::event(h, reference)?;
    let phase = read::phase(h, reference)?;
    let id = read::id(h, reference)?;
    let (_, map) = directory(h, state, phase)?;
    let Some((_, entry)) = locate(h, h.map_value(map, event), id)? else {
        return Err(h.error(&format!(
            "ability event subscription {} is missing",
            h.string(id)
        )));
    };
    attach(h, owner, reference, handler, read::handler_id(h, entry)?)
}

fn attach(h: &Heap, owner: V, reference: V, handler: V, handler_id: V) -> R {
    let handlers = h.fixed(owner, dispatcher::HANDLERS);
    if h.map_value(handlers, handler_id) != V::U {
        return Err(h.error(&format!(
            "ability event handler {} is already bound",
            h.string(handler_id)
        )));
    }
    h.table_call(handlers, "set", &[handler_id, handler])?;
    let release = h.function(dispose, &[reference, handler_id], owner);
    Ok(h.record(table::HANDLE, &[h.array(vec![reference]), release]))
}

fn dispose(h: &Heap, f: V, owner: V, _args: &[V]) -> R {
    let reference = h.capture(f, 0);
    unregister_ability_event(
        h,
        read::state(h, reference)?,
        read::event(h, reference)?,
        read::phase(h, reference)?,
        read::id(h, reference)?,
    )?;
    h.table_call(
        h.fixed(owner, dispatcher::HANDLERS),
        "delete",
        &[h.capture(f, 1)],
    )?;
    Ok(V::U)
}

pub(super) fn has_listeners(h: &Heap, owner: V, event: V) -> R {
    let phases = read::phases(h, h.fixed(owner, dispatcher::STATE))?;
    for stage in [Phase::Callback, Phase::Action, Phase::Skill, Phase::Combo] {
        if h.map_value(registry(h, phases, stage)?, event) != V::U {
            return Ok(V::T);
        }
    }
    Ok(V::F)
}

enum Handlers {
    Directory(V),
    Resolve(Callback),
}

impl Handlers {
    fn phase(&self, h: &Heap, entries: V, context: V) -> R {
        let answer = rules::snapshot(
            count(h, entries),
            |i| {
                let id = read::handler_id(h, h.array_get(entries, i))?;
                let handler = match self {
                    Self::Directory(map) => {
                        let handler = h.map_value(*map, id);
                        if handler == V::U {
                            return Err(h.error(&format!(
                                "ability event handler {} is not bound",
                                h.string(id)
                            )));
                        }
                        handler
                    }
                    Self::Resolve(callback) => callback.invoke(h, &[id])?,
                };
                Ok(h.bind_callback(handler, V::U))
            },
            |handler| handler.invoke(h, &[context]),
        )?;
        Ok(answer.unwrap_or(V::U))
    }
}

pub(super) fn dispatch_phase(h: &Heap, entries: V, resolve: V, context: V) -> R {
    Handlers::Resolve(h.bind_callback(resolve, V::U)).phase(h, entries, context)
}

enum ComboListener {
    Interface(V),
    Registered(V),
    None,
}

fn notify(h: &Heap, listener: V, context: V) -> R {
    call::on_ability_event(h, listener)?
        .bind(h, listener)
        .invoke(h, &[context])
}

// 只有存在接收者时才需要 {event, payload}。各阶段与连携条件读取同一份上下文。
struct Event<'a> {
    name: V,
    payload: V,
    context: V,
    build: Option<&'a mut dyn FnMut() -> R>,
}

impl<'a> Event<'a> {
    fn from_context(h: &Heap, context: V) -> Result<Self, V> {
        Ok(Self {
            name: read::event(h, context)?,
            payload: V::U,
            context,
            build: None,
        })
    }
    fn new(name: V, payload: V) -> Self {
        Self {
            name,
            payload,
            context: V::U,
            build: None,
        }
    }
    fn materialize(&mut self) -> R {
        if let Some(build) = self.build.take() {
            self.payload = build()?;
        }
        Ok(self.payload)
    }
    fn context(&mut self, h: &Heap) -> R {
        if self.context == V::U {
            self.context = h.record(table::EVENT, &[self.name, self.materialize()?]);
        }
        Ok(self.context)
    }

    fn dispatch(&mut self, h: &Heap, owner: V, skills: V, listener: ComboListener) -> R {
        self.route(
            h,
            h.fixed(owner, dispatcher::STATE),
            Handlers::Directory(h.fixed(owner, dispatcher::HANDLERS)),
            skills,
            listener,
        )
    }

    fn route(
        &mut self,
        h: &Heap,
        state: V,
        handlers: Handlers,
        skills: V,
        listener: ComboListener,
    ) -> R {
        let phases = read::phases(h, state)?;
        for stage in rules::ORDER {
            match stage {
                Stage::Registered(phase) => {
                    let entries = h.map_value(registry(h, phases, phase)?, self.name);
                    if entries != V::U {
                        handlers.phase(h, entries, self.context(h)?)?;
                    }
                }
                Stage::Skills => {
                    rules::snapshot(
                        count(h, skills),
                        |i| Ok(h.array_get(skills, i)),
                        |item| notify(h, item, self.context(h)?),
                    )?;
                }
                Stage::Combo => match listener {
                    ComboListener::Interface(item) if !item.is_nullish() => {
                        notify(h, item, self.context(h)?)?;
                    }
                    ComboListener::Registered(owner) => {
                        let runtime = h.fixed(owner, environment::COMBO_CONDITIONS);
                        if let Some(entries) = combo_entries(h, runtime, self.name) {
                            check_candidates(h, entries, self.context(h)?)?;
                        }
                    }
                    _ => {}
                },
            }
        }
        Ok(V::U)
    }
}

pub(super) fn dispatch_ability_event(
    h: &Heap,
    state: V,
    context: V,
    resolve: V,
    skills: V,
    combo: V,
) -> R {
    Event::from_context(h, context)?.route(
        h,
        state,
        Handlers::Resolve(h.bind_callback(resolve, V::U)),
        skills,
        ComboListener::Interface(combo),
    )
}

pub(super) fn dispatch(h: &Heap, owner: V, context: V, skills: V, combo: V) -> R {
    Event::from_context(h, context)?.dispatch(h, owner, skills, ComboListener::Interface(combo))
}

pub(super) fn has_ability_event_action_context_binding(_h: &Heap, event: V) -> R {
    Ok(V::bool(table::binding(event).is_some()))
}

fn endpoints(h: &Heap, event: V) -> Result<Option<(V, V)>, V> {
    let name = read::event(h, event)?;
    let Some(binding) = table::binding(name) else {
        return Ok(None);
    };
    let payload = read::payload(h, event)?;
    let (input, trigger) = binding.resolve(|endpoint| {
        let id = match endpoint {
            Endpoint::Source => read::source_id(h, payload)?,
            Endpoint::Target => read::target_id(h, payload)?,
        };
        if id == V::U {
            return Err(h.error(&format!(
                "{} has no {} required by action-context metadata",
                h.string(name),
                endpoint.name(),
            )));
        }
        Ok(id)
    })?;
    Ok(Some((input, trigger.unwrap_or(V::NULL))))
}

pub(super) fn resolve_ability_event_action_context_binding(h: &Heap, event: V) -> R {
    let Some((input, trigger)) = endpoints(h, event)? else {
        return Ok(V::U);
    };
    Ok(h.record(table::BINDING, &[input, trigger]))
}

pub(super) fn resolve_ability_event_runtime_action_context(h: &Heap, _owner: V, event: V) -> R {
    let Some((input, trigger)) = endpoints(h, event)? else {
        return Ok(V::U);
    };
    let input = port::runtime_target_from_entity_id(h, &[input])?;
    let trigger = if trigger == V::NULL {
        V::NULL
    } else {
        port::runtime_target_from_entity_id(h, &[trigger])?
    };
    Ok(h.record(table::TARGETS, &[input, trigger]))
}

// 触发目标组的临时覆盖由连携条件和 Buff 监听者共用。异常路径也须恢复外层目标。
pub(super) fn with_trigger(h: &Heap, owner: V, target: V, execute: impl FnOnce() -> R) -> R {
    let groups = read::groups(h, h.fixed(owner, targets::RUNTIME_STATE))?;
    let previous = h.map_value(groups, k::TRIGGER);
    if target.is_nullish() {
        h.table_call(groups, "delete", &[k::TRIGGER])?;
    } else {
        targets::set_single(h, owner, &[k::TRIGGER, target])?;
    }
    let result = execute();
    if previous == V::U {
        h.table_call(groups, "delete", &[k::TRIGGER])?;
    } else {
        h.table_call(groups, "set", &[k::TRIGGER, previous])?;
    }
    result
}

// 订阅对象不进入战斗切面，选用和 TS 相同的注册表。移除时按本次注册对象匹配，
// 多次 dispose 不能删除之后在同一事件名下注册的新监听器。
pub(super) fn register_pending_condition(h: &Heap, owner: V, options: V) -> R {
    let name = read::event(h, options)?;
    if table::binding(name).is_none() {
        return Err(h.error(&format!(
            "unaudited AbilityEvent action-context binding '{}'",
            h.string(name)
        )));
    }
    let direct = read::direct_blackboard(h, options)?;
    let initial = read::initial_values(h, options)?;
    let blackboard = if direct.is_nullish() {
        let values = if initial.is_nullish() {
            h.object(&[])
        } else {
            initial
        };
        action_blackboard::new(h, &[values, read::entity_blackboard(h, options)?])?
    } else {
        direct
    };
    let entry = h.record(
        table::CANDIDATE,
        &[
            options,
            blackboard,
            targets::new(h, &[])?,
            V::bool(initial != V::NULL),
        ],
    );
    let registrations = h.fixed(owner, combo::REGISTRATIONS);
    let mut entries = h.map_value(registrations, name);
    if entries.is_nullish() {
        entries = h.array(vec![entry]);
        h.table_call(registrations, "set", &[name, entries])?;
    } else {
        h.array_set(entries, h.collection_len(entries), entry)?;
    }
    let dispose = h.function(unregister_candidate, &[name, entries, entry], owner);
    Ok(h.record(table::RELEASE, &[dispose]))
}

fn unregister_candidate(h: &Heap, closure: V, owner: V, _args: &[V]) -> R {
    let entries = h.capture(closure, 1);
    let entry = h.capture(closure, 2);
    let empty = h.write(entries, |value| {
        let Data::Collection(Collection::Array(items)) = value else {
            unreachable!()
        };
        let Some(index) = items.iter().position(|&item| item == entry) else {
            return false;
        };
        items.remove(index);
        items.is_empty()
    });
    if empty {
        h.table_call(
            h.fixed(owner, combo::REGISTRATIONS),
            "delete",
            &[h.capture(closure, 0)],
        )?;
    }
    Ok(V::U)
}

struct Registration {
    options: V,
    board: V,
    targets: V,
    capture: bool,
}

impl Registration {
    fn read(h: &Heap, entry: V) -> Self {
        h.read(entry, |value| {
            let Data::Record(table::CANDIDATE, slots) = value else {
                unreachable!("invalid combo subscription")
            };
            Self {
                options: slots[0],
                board: slots[1],
                targets: slots[2],
                capture: slots[3] == V::T,
            }
        })
    }
}

pub(super) fn has_combo_listeners(h: &Heap, owner: V, event: V) -> R {
    let registrations = h.fixed(owner, combo::REGISTRATIONS);
    Ok(V::bool(count(h, h.map_value(registrations, event)) != 0))
}

fn combo_entries(h: &Heap, owner: V, name: V) -> Option<V> {
    if h.truth(h.fixed(owner, combo::DISABLE_TRIGGER_COMBO_SKILL)) {
        return None;
    }
    let subscriptions = h.map_value(h.fixed(owner, combo::REGISTRATIONS), name);
    (subscriptions != V::U).then_some(subscriptions)
}

pub(super) fn on_ability_event(h: &Heap, owner: V, event: V) -> R {
    if let Some(entries) = combo_entries(h, owner, read::event(h, event)?) {
        check_candidates(h, entries, event)?;
    }
    Ok(V::U)
}

fn check_candidates(h: &Heap, entries: V, event: V) -> R {
    let mut binding = None;
    rules::snapshot(
        h.collection_len(entries),
        |i| Ok(h.array_get(entries, i)),
        |entry| candidate(h, entry, event, &mut binding),
    )?;
    Ok(V::U)
}

fn candidate(h: &Heap, entry: V, event: V, binding: &mut Option<(V, V)>) -> R {
    let registration = Registration::read(h, entry);
    let options = registration.options;
    let call = |function| h.bind_callback(function, options).invoke(h, &[]);
    if !h.truth(call(read::is_owner_alive(h, options)?)?)
        || h.truth(call(read::is_owner_silenced(h, options)?)?)
    {
        return Ok(V::U);
    }
    let cooldown = call(read::current_combo_cooldown(h, options)?)?;
    if cooldown == V::NULL {
        return Err(h.error("combo condition requires current ComboSkill cooldown"));
    }
    if !h.truth(port::is_skill_cooldown_ready(h, &[cooldown])?) {
        return Ok(V::U);
    }
    // 事件的两个实体 ID 固定。直到有候选通过冷却判定才解析，实体本身仍按每个候选重新查找。
    if binding.is_none() {
        *binding = endpoints(h, event)?;
    }
    let Some((input, trigger)) = *binding else {
        return Err(h.error(&format!(
            "unaudited action context for '{}'",
            h.string(read::event(h, event)?)
        )));
    };
    if input == k::BATTLE || trigger == k::BATTLE {
        return Ok(V::U);
    }

    let resolve = h.bind_callback(read::resolve_target(h, options)?, options);
    let target = |id| -> R {
        let value = resolve.invoke(h, &[id])?;
        Ok(h.freeze(h.spread(h.object(&[]), value)?))
    };
    let input = target(input)?;
    let trigger = if trigger == V::NULL {
        V::NULL
    } else {
        target(trigger)?
    };
    let operations = read::operations(h, options)?;
    let context = h.record(
        table::CONTEXT,
        &[
            registration.board,
            registration.targets,
            port::single_target_list(h, &[input])?,
            read::owner_id(h, options)?,
            read::source_id(h, options)?,
            event,
        ],
    );
    let trace = read::execution_trace(h, operations)?;
    let candidate = Candidate {
        registration,
        event,
        context,
        input,
        trigger,
    };
    if h.truth(trace) {
        // 只有显式跟踪才需要把执行入口作为回调交给记录器。
        let recorder = read::recorder(h, trace)?;
        let callback = h.function(
            traced_candidate,
            &[entry, event, context, input, trigger],
            V::U,
        );
        call::observe_call(h, recorder)?.invoke(h, recorder, &[k::COMBO_CANDIDATE, callback])?;
    } else {
        candidate.run(h)?;
    }
    Ok(V::U)
}

struct Candidate {
    registration: Registration,
    event: V,
    context: V,
    input: V,
    trigger: V,
}

impl Candidate {
    fn run(self, h: &Heap) -> R {
        let Registration {
            options,
            board,
            targets,
            capture,
        } = self.registration;
        let passed = with_trigger(h, targets, self.trigger, || {
            super::actions::execute_instant(
                h,
                read::operations(h, options)?,
                self.context,
                read::sequence(h, options)?,
            )
        })?;
        if h.truth(passed) {
            let trigger = if self.trigger == V::NULL {
                V::NULL
            } else {
                h.array(vec![self.trigger])
            };
            let pairs = if capture {
                h.freeze(action_blackboard::snapshot(h, board, &[])?)
            } else {
                V::NULL
            };
            let pending = h.record(
                table::PENDING,
                &[self.event, h.array(vec![self.input]), trigger, pairs],
            );
            h.bind_callback(read::on_pending(h, options)?, options)
                .invoke(h, &[pending])?;
        }
        Ok(passed)
    }
}

fn traced_candidate(h: &Heap, closure: V, _: V, _: &[V]) -> R {
    Candidate {
        registration: Registration::read(h, h.capture(closure, 0)),
        event: h.capture(closure, 1),
        context: h.capture(closure, 2),
        input: h.capture(closure, 3),
        trigger: h.capture(closure, 4),
    }
    .run(h)
}

pub(super) fn events_for(h: &Heap, owner: V, id: V) -> R {
    let dispatchers = h.fixed(owner, environment::EVENTS);
    let current = h.map_value(dispatchers, id);
    if current != V::U {
        return Ok(current);
    }
    let states = h.fixed(owner, environment::EVENT_STATES);
    let value = dispatcher::new(h, &[h.map_value(states, id)])?;
    h.table_call(dispatchers, "set", &[id, value])?;
    h.table_call(states, "set", &[id, h.fixed(value, dispatcher::STATE)])?;
    Ok(value)
}

pub(super) fn emit_infliction(h: &Heap, owner: V, id: V, event: V, payload: V) -> R {
    let listener = if table::forwards(event, true) {
        ComboListener::Registered(owner)
    } else {
        ComboListener::None
    };
    Event::new(event, payload).dispatch(h, events_for(h, owner, id)?, V::U, listener)
}

pub(super) fn emit(h: &Heap, owner: V, id: V, event: V, payload: V) -> R {
    publish_event(h, owner, id, &mut Event::new(event, payload), false)
}

pub(super) fn publish(h: &Heap, owner: V, id: V, context: V) -> R {
    let mut event = Event::from_context(h, context)?;
    event.payload = read::payload(h, context)?;
    publish_event(h, owner, id, &mut event, false)
}

// 接收者共享同一份载荷。延迟创建载荷不提前冻结监听器，重入后下一阶段仍读实时目录。
pub(super) fn emit_deferred(
    h: &Heap,
    owner: V,
    destinations: &[(V, V)],
    critical: bool,
    mut build: impl FnMut() -> R,
) -> R {
    let mut event = Event {
        name: V::U,
        payload: V::U,
        context: V::U,
        build: Some(&mut build),
    };
    for &(id, name) in destinations {
        event.name = name;
        event.context = V::U;
        publish_event(h, owner, id, &mut event, critical)?;
    }
    Ok(event.payload)
}

fn publish_event(h: &Heap, owner: V, id: V, event: &mut Event<'_>, critical_hint: bool) -> R {
    let frame_event = match event.name {
        k::BUFF_CONSUMED => Some(k::BUFF_CONSUMED_FRAME_END),
        k::BUFF_ABSORBED => Some(k::BUFF_ABSORBED_FRAME_END),
        _ => None,
    };
    if let Some(name) = frame_event {
        if needs_buff_frame_end_event(h, owner, id, name)? == V::T {
            enqueue(h, owner, id, name, event.materialize()?)?;
        }
    }
    let dispatcher = events_for(h, owner, id)?;
    let listener = if id != k::BATTLE && table::forwards(event.name, false) {
        ComboListener::Registered(owner)
    } else {
        ComboListener::None
    };
    event.dispatch(h, dispatcher, V::U, listener)?;

    // 暴击响应是常规伤害事件处理后的独立派发，复用本次载荷，不再次触发连携条件。
    let critical = match event.name {
        k::TAKE_DAMAGE => k::TAKE_CRITICAL_DAMAGE,
        k::OUTPUT_DAMAGE => k::OUTPUT_CRITICAL_DAMAGE,
        _ => return Ok(V::U),
    };
    let triggers = if event.build.is_some() {
        critical_hint
    } else {
        h.truth(port::is_critical_damage_payload(h, &[event.payload])?)
    };
    if triggers {
        event.name = critical;
        event.context = V::U;
        event.dispatch(h, dispatcher, V::U, ComboListener::None)?;
    }
    Ok(V::U)
}

pub(super) fn needs_buff_frame_end_event(h: &Heap, owner: V, id: V, event: V) -> R {
    if has_listeners(h, events_for(h, owner, id)?, event)? == V::T {
        return Ok(V::T);
    }
    if id == k::BATTLE {
        return Ok(V::F);
    }
    has_combo_listeners(h, h.fixed(owner, environment::COMBO_CONDITIONS), event)
}

fn frame_batches(h: &Heap, owner: V) -> R {
    read::buff_frame_end_events(
        h,
        read::shared(h, h.fixed(owner, environment::RUNTIME_STATE))?,
    )
}

// 键仍用原有的 JSON 数组编码，保证恢复的 pending 与后来入队的同帧变化合并。
fn enqueue(h: &Heap, owner: V, id: V, event: V, source: V) -> R {
    let batches = frame_batches(h, owner)?;
    let mut state = h.map_value(batches, id);
    if state == V::U {
        state = h.record(table::BATCH, &[h.collection_new("Map", &[])?]);
        h.table_call(batches, "set", &[id, state])?;
    }
    let layers = read::layers(h, source)?;
    let buff = read::buff(h, source)?;
    let instance = if buff.is_nullish() {
        V::U
    } else {
        read::instance_id(h, buff)?
    };
    let identity = if instance.is_nullish() {
        h.array(vec![read::target_id(h, source)?, read::buff_id(h, source)?])
    } else {
        instance
    };
    let cast = read::skill_cast_info(h, source)?;
    let cast_id = if cast.is_nullish() {
        V::U
    } else {
        read::skill_cast_id(h, cast)?
    };
    let cast_id = if cast_id.is_nullish() {
        V::num(0.0)
    } else {
        cast_id
    };
    let frame = read::frame(h, environment::require_clock(h, owner, &[])?)?;
    let key = h.json_stringify(h.array(vec![event, identity, cast_id, frame]))?;
    let pending = read::pending(h, state)?;
    let previous = h.map_value(pending, key);
    let (kept, payload, count) = if previous == V::U {
        let runtime = if buff.is_nullish() {
            V::NULL
        } else {
            read::runtime_state(h, buff)?
        };
        let runtime = if runtime.is_nullish() {
            V::NULL
        } else {
            runtime
        };
        (runtime, h.rest(source, &[k::LAYERS, k::BUFF])?, layers)
    } else {
        let original = read::payload(h, previous)?;
        let sum = V::num(read::layer_count(h, original)?.number() + layers.number());
        (
            read::buff(h, previous)?,
            h.spread(h.object(&[]), original)?,
            sum,
        )
    };
    h.define(payload, k::LAYER_COUNT, count);
    let next = h.record(table::FRAME_END, &[event, kept, payload]);
    h.table_call(pending, "set", &[key, next])?;
    Ok(V::U)
}

fn is_finished(h: &Heap, f: V, _: V, _: &[V]) -> R {
    read::finished(h, read::lifecycle(h, h.capture(f, 0))?)
}

fn restored_buff(h: &Heap, state: V) -> R {
    if state == V::NULL {
        return Ok(V::NULL);
    }
    let instance = read::instance_id(h, read::identity(h, state)?)?;
    let blackboard = table::blackboard(h, read::blackboard(h, state)?)?;
    let buff = h.object(&[
        (k::RUNTIME_STATE, state),
        (k::INSTANCE_ID, instance),
        (k::BLACKBOARD, blackboard),
    ]);
    h.method(
        buff,
        k::IS_FINISHED,
        h.function(is_finished, &[state], V::HOLE),
        "get",
    );
    Ok(buff)
}

pub(super) fn flush_buff_frame_end_events(h: &Heap, owner: V) -> R {
    let batches = frame_batches(h, owner)?;
    if h.collection_len(batches) == 0 {
        return Ok(V::U);
    }
    // 先固定发布者。本轮轮到该发布者时取走其队列；同步回调仍可向后面的发布者入队。
    for (id, state) in h.collection_entries(batches) {
        if h.map_value(frame_batches(h, owner)?, id) != state {
            continue;
        }
        let pending = read::pending(h, state)?;
        write::pending(h, state, h.collection_new("Map", &[])?)?;
        let mut cursor = h.local_iter(pending)?;
        while let Some((_, item)) = h.local_pair(&mut cursor)? {
            if h.map_value(frame_batches(h, owner)?, id) != state {
                break;
            }
            let name = read::event(h, item)?;
            if needs_buff_frame_end_event(h, owner, id, name)? == V::T {
                let payload = h.spread(h.object(&[]), read::payload(h, item)?)?;
                h.define(payload, k::BUFF, restored_buff(h, read::buff(h, item)?)?);
                emit(h, owner, id, name, payload)?;
            }
        }
    }
    Ok(V::U)
}

pub(super) fn publish_before_buff_immunity(h: &Heap, event: V, hooks: V) -> R {
    if hooks.is_nullish()
        || (!h.truth(read::before_output(h, hooks)?) && !h.truth(read::before_added(h, hooks)?))
    {
        return Ok(V::T);
    }
    let info = h.rest(event, &[k::IS_EXTRA])?;
    for listener in [read::before_output, read::before_added] {
        let payload = h.spread(h.object(&[]), info)?;
        h.define(
            payload,
            k::TERMINATION,
            h.record(table::TERMINATION, &[V::F]),
        );
        let callback = listener(h, hooks)?;
        if !callback.is_nullish() {
            h.bind_callback(callback, hooks).invoke(h, &[payload])?;
        }
        if h.truth(read::is_terminated(h, read::termination(h, payload)?)?) {
            return Ok(V::F);
        }
    }
    Ok(V::T)
}

fn buff_tags(h: &Heap, definition: V) -> R {
    let tags = read::apply_tags(h, definition)?;
    Ok(if tags.is_nullish() {
        h.array(Vec::new())
    } else {
        tags
    })
}

pub(super) fn collect_buff_blackboard(
    h: &Heap,
    owner: V,
    target: V,
    definition: V,
    source: V,
    board: V,
    modified: V,
    cast: V,
) -> R {
    emit_deferred(
        h,
        owner,
        &[
            (target, k::COLLECT_ADDED_BUFF_BLACKBOARD),
            (source, k::COLLECT_OUTPUT_BUFF_BLACKBOARD),
        ],
        false,
        || {
            Ok(h.record(
                table::COLLECT,
                &[
                    target,
                    source,
                    read::id(h, definition)?,
                    buff_tags(h, definition)?,
                    board,
                    modified,
                    cast,
                ],
            ))
        },
    )?;
    Ok(V::U)
}

fn optional(value: V) -> V {
    if value == V::U {
        V::HOLE
    } else {
        value
    }
}

pub(super) fn emit_buff_finished(h: &Heap, owner: V, id: V, buff: V, reason: V, cast: V) -> R {
    let destinations = [(id, k::FINISHED_BUFF), (id, k::BUFF_ENDS_EARLY)];
    let n = if matches!(reason, k::EARLY | k::IGNITE) {
        2
    } else {
        1
    };
    emit_deferred(h, owner, &destinations[..n], false, || {
        let definition = read::definition(h, buff)?;
        Ok(h.record(
            table::FINISHED,
            &[
                buff,
                optional(cast),
                id,
                id,
                read::id(h, definition)?,
                buff_tags(h, definition)?,
                reason,
            ],
        ))
    })?;
    Ok(V::U)
}

pub(super) fn emit_buff_enhance_changed(
    h: &Heap,
    owner: V,
    id: V,
    buff: V,
    layers: V,
    reason: V,
    cast: V,
) -> R {
    if layers.number() > 0.0 {
        let receipts = h.fixed(owner, environment::BUFF_RECEIPTS);
        h.bind_callback(read::enhance_attempted(h, receipts)?, receipts)
            .invoke(h, &[buff, layers, cast])?;
    }
    emit_deferred(h, owner, &[(id, k::BUFF_ENHANCE_CHANGED)], false, || {
        let definition = read::definition(h, buff)?;
        Ok(h.record(
            table::ENHANCED,
            &[
                id,
                buff,
                read::id(h, definition)?,
                buff_tags(h, definition)?,
                layers,
                optional(cast),
                optional(reason),
            ],
        ))
    })?;
    Ok(V::U)
}
