//! CombatBuff 与 CombatBuffContainer 的实例适配。作用域内只保留句柄，事件可以重入。
pub(super) use super::buff_operations::source_handlers;
use super::{
    battle::{
        buffs::{self as domain, Application, Clock, Deltas, Members},
        lifecycle::*,
    },
    buff_events as events,
    buff_tick::{self, Binding, Buff},
    buffs_ports::{self as port, combat_buff as buff, combat_buff_container as container, read},
    *,
};
use std::rc::Rc;

/// 修正器的条件图可能在构造期间先于持续动作请求 runtimeFor。
/// 状态在 #initialize 之后已确定，可提前创建同一个宿主，构造结束再绑定其动作。
pub(super) fn handle(h: &Heap, owner: V) -> R {
    let existing = h.fixed(owner, buff::TICK_HOST);
    if existing != V::U {
        return Ok(existing);
    }
    let state = h.fixed(owner, buff::STATE);
    let clock = match read::time_clock(h, h.fixed(owner, buff::DEFINITION))? {
        V::U | V::NULL | keys::DEFAULT => Clock::Default,
        port::keys::GLOBAL => Clock::Global,
        port::keys::SELF => Clock::SelfScaled,
        _ => Clock::Unknown,
    };
    let handle = buff_tick::bind(
        h,
        Binding {
            state: read::lifecycle(h, state)?,
            trigger: read::trigger(h, state)?,
            clock,
            periodic: false,
            during_enable: false,
            actions: None,
        },
    )?;
    h.write_fixed(owner, buff::TICK_HOST, handle);
    Ok(handle)
}

pub(super) fn bind(h: &Heap, owner: V, periodic: bool, during_enable: bool) -> R {
    let handle = handle(h, owner)?;
    if periodic || during_enable {
        let actions = super::buff_operations::bind_actions(h, owner, periodic, during_enable)?;
        h.write(handle, |data| {
            let Data::TickBinding(binding) = data else {
                unreachable!()
            };
            binding.periodic = periodic;
            binding.during_enable = during_enable;
            let plan = Rc::make_mut(binding.actions.get_or_insert_with(Rc::default));
            plan.periodic = actions.periodic;
            plan.external = actions.external;
            plan.scheduled = actions.scheduled;
        });
    }
    Ok(handle)
}

#[inline]
pub(super) fn instance<T>(heap: &Heap, owner: V, context: T) -> Buff<'_, T> {
    let handle = heap.fixed(owner, buff::TICK_HOST);
    let binding = heap.read(handle, |data| {
        let Data::TickBinding(binding) = data else {
            unreachable!()
        };
        binding.clone()
    });
    Buff {
        heap,
        owner,
        binding,
        context,
    }
}

impl BuffTriggerHost for Buff<'_> {
    type Error = V;

    fn update_trigger<T>(&self, visit: impl FnOnce(&mut BuffTrigger) -> T) -> T {
        self.heap.write(self.binding.trigger, |data| {
            let Data::Trigger(state) = data else {
                unreachable!()
            };
            visit(state)
        })
    }
    fn is_enabled(&self) -> Result<bool, V> {
        Ok(self.lifecycle(|s| s.enabled))
    }
    fn trigger(&self) -> Result<(), V> {
        if let Some(plan) = &self.binding.actions {
            super::buff_operations::trigger(self.heap, self.owner, plan)?;
        }
        Ok(())
    }
}

impl BuffTickHost for Buff<'_> {
    fn has_tick_actions(&self) -> bool {
        self.binding.periodic || self.binding.during_enable
    }
    fn invalid_delta(&self) -> V {
        self.heap.error("buff delta time must be finite")
    }
    fn trigger(&self, elapsed: f64) -> Result<(), V> {
        if self.binding.periodic {
            BuffTrigger::advance(self, elapsed)?;
        }
        Ok(())
    }
    fn tick_during_enable(&self, elapsed: f64) -> Result<(), V> {
        if let Some(actions) = &self.binding.actions {
            super::buff_operations::advance_actions(
                self.heap,
                self.owner,
                actions,
                V::num(elapsed),
            )?;
        }
        Ok(())
    }
    fn can_timed_grow(&self) -> Result<bool, V> {
        events::can_timed_grow(self.heap, self.owner, &[]).map(|v| v == V::T)
    }
    fn grow_timed(&self) -> Result<bool, V> {
        events::grow_timed(self.heap, self.owner, &[]).map(|v| v == V::T)
    }
    fn finish_lifetime(&self) -> Result<(), V> {
        events::finish_lifetime(self.heap, self.owner, &[]).map(drop)
    }
}

pub(super) fn trigger(h: &Heap, owner: V, delta: V) -> R {
    // 首次启用的 triggerInternal(0) 与正常帧共用触发器。
    BuffTrigger::advance(&instance(h, owner, ()), h.num(delta))?;
    Ok(V::U)
}

fn deltas(h: &Heap, delta: V) -> Result<Deltas, V> {
    if delta.is_num() {
        return Ok(Deltas::Uniform(delta.number()));
    }
    // AbilityTickDeltas 中的这三个增量在同一宿主本轮推进期间只读。
    Ok(Deltas::Scaled {
        global: h.num(read::global_scaled_delta_seconds(h, delta)?),
        local: h.num(read::self_scaled_delta_seconds(h, delta)?),
        combined: h.num(read::global_and_self_scaled_delta_seconds(h, delta)?),
    })
}

pub(super) fn tick(h: &Heap, owner: V, delta: V) -> R {
    let host = instance(h, owner, ());
    if host.lifecycle(|s| s.finished) {
        return Ok(V::U);
    }
    let seconds = deltas(h, delta)?.elapsed(host.binding.clock);
    BuffLifecycle::tick(&host, seconds)?;
    Ok(V::U)
}

pub(super) fn recycle(h: &Heap, owner: V) -> R {
    let host = instance(h, owner, ());
    if host.lifecycle(|s| s.recycled) || h.fixed(owner, buff::RECYCLING) == V::T {
        return Ok(V::U);
    }
    if !host.lifecycle(|s| s.finished) {
        return Err(h.error("Cannot recycle an active Buff"));
    }
    // 按登记顺序获取本轮回调。回调可以注销自身或其他回调。
    let ids = read::recycle_callback_ids(h, h.fixed(owner, buff::STATE))?;
    let bindings = h.fixed(owner, buff::RECYCLE_CALLBACKS);
    let mut callbacks = Vec::with_capacity(h.collection_len(ids));
    for index in 0..h.collection_len(ids) {
        let id = h.array_get(ids, index);
        let function = h.map_value(bindings, id);
        if function == V::U {
            return Err(h.error(&format!(
                "Buff recycle callback '{}' is not bound",
                h.string(id)
            )));
        }
        callbacks.push(h.bind_callback(function, V::U));
    }
    h.write_fixed(owner, buff::RECYCLING, V::T);
    let group = h.fixed(owner, buff::STACKING_GROUP);
    if !group.is_nullish() {
        port::buff_stacking_group::remove_recycled(h, group, &[owner])?;
    }
    h.write_fixed(owner, buff::STACKING_GROUP, V::NULL);
    let outcome = callbacks
        .into_iter()
        .try_for_each(|callback| callback.invoke(h, &[]).map(drop));
    host.update(|s| s.recycled = true);
    h.write_fixed(owner, buff::RECYCLING, V::F);
    h.table_call(bindings, "clear", &[])?;
    h.array_resize(ids, 0)?;
    outcome?;
    Ok(V::U)
}

struct Container<'a> {
    h: &'a Heap,
    owner: V,
    plan: Rc<buff_tick::Plan>,
}

pub(super) fn bind_container(h: &Heap, owner: V, state: V) -> R {
    let tables = buff_tick::Tables {
        members: h.fixed(owner, container::MEMBERS),
        member_ids: read::member_ids(h, state)?,
        bindings: h.fixed(owner, container::MEMBER_BINDINGS),
        instances: read::instances(h, state)?,
        groups: h.fixed(owner, container::STACKING_GROUPS),
        stacking_groups: read::stacking_groups(h, state)?,
        cooldowns: read::adding_cooldowns(h, state)?,
    };
    let plan = h.alloc(Data::BuffPlan(Rc::new(buff_tick::Plan::new(tables))));
    h.write_fixed(owner, container::RECYCLE_PENDING, plan);
    Ok(state)
}

fn with_plan<T>(h: &Heap, owner: V, read: impl FnOnce(&Rc<buff_tick::Plan>) -> T) -> T {
    h.read(h.fixed(owner, container::RECYCLE_PENDING), |data| {
        let Data::BuffPlan(plan) = data else {
            unreachable!()
        };
        read(plan)
    })
}

pub(super) fn mark_recycle_pending(h: &Heap, owner: V) -> R {
    with_plan(h, owner, |plan| plan.pending.set(true));
    Ok(V::U)
}

pub(super) fn bind_member(h: &Heap, owner: V, buff: V) -> R {
    let host = instance(h, buff, ());
    let finished = host.lifecycle(|s| s.finished);
    let has_keywords =
        h.collection_len(read::keyword_enhancements(h, h.fixed(buff, buff::STATE))?) != 0;
    let members = h.fixed(owner, container::MEMBERS);
    h.array_set(members, h.collection_len(members), buff)?;
    h.table_call(
        h.fixed(owner, container::MEMBER_BINDINGS),
        "set",
        &[h.fixed(buff, buff::INSTANCE_ID), buff],
    )?;
    // 登记引用必须走写屏障。计划只记录推进信息，不复制生命周期值。
    h.write(h.fixed(owner, container::RECYCLE_PENDING), |data| {
        let Data::BuffPlan(plan) = data else {
            unreachable!()
        };
        plan.attach(&host.binding, finished, has_keywords);
    });
    Ok(V::U)
}

impl<'a> Container<'a> {
    fn new(h: &'a Heap, owner: V) -> Self {
        Self {
            h,
            owner,
            plan: with_plan(h, owner, Rc::clone),
        }
    }
    fn advance_cooldowns(&self, seconds: f64) -> Result<(), V> {
        let h = self.h;
        if !seconds.is_finite() {
            return Err(h.error("buff delta time must be finite"));
        }
        let table = self.plan.tables.cooldowns;
        if h.collection_len(table) == 0 {
            return Ok(());
        }
        let delta = seconds.max(0.);
        let mut cursor = h.local_iter(table)?;
        while let Some((key, values)) = h.local_pair(&mut cursor)? {
            let empty = h.write(values, |data| {
                let Data::Collection(Collection::Array(items)) = data else {
                    unreachable!()
                };
                domain::advance_cooldowns(items, delta, |v| v.number(), V::num);
                items.is_empty()
            });
            if empty {
                h.table_call(table, "delete", &[key])?;
            }
        }
        Ok(())
    }
}

impl Members for Container<'_> {
    type Buff = V;
    type Error = V;
    fn tick_until_callback(&self, start: usize, deltas: Deltas) -> Result<Option<usize>, V> {
        let h = self.h;
        let step = h.buff_states(|states| self.plan.advance(states, start, deltas));
        let Some((index, next, due)) = step else {
            return Ok(None);
        };
        let host = instance(h, h.array_get(self.plan.tables.members, index), ());
        BuffLifecycle::resume(&host, next, |_| BuffTrigger::dispatch(&host, due))?;
        Ok(Some(index))
    }
    fn last_finished(&self, before: usize) -> Option<(usize, V)> {
        let index = self
            .h
            .buff_states(|states| self.plan.last_finished(states, before))?;
        Some((index, self.h.array_get(self.plan.tables.members, index)))
    }
    fn take_recycle_pending(&self) -> bool {
        self.plan.pending.replace(false)
    }
    fn detach(&self, index: usize) -> Result<(), V> {
        let remove = |array| {
            self.h.write(array, |data| {
                let Data::Collection(Collection::Array(items)) = data else {
                    unreachable!()
                };
                if index < items.len() {
                    items.remove(index);
                }
            })
        };
        remove(self.plan.tables.members);
        self.plan.detach(index);
        remove(self.plan.tables.member_ids);
        Ok(())
    }
    fn recycle(&self, owner: V) -> Result<(), V> {
        recycle(self.h, owner).map(drop)
    }
    fn retry_recycle(&self) {
        self.plan.pending.set(true);
    }
    fn unbind(&self, owner: V) -> Result<(), V> {
        let h = self.h;
        let id = h.fixed(owner, buff::INSTANCE_ID);
        h.table_call(self.plan.tables.bindings, "delete", &[id])?;
        h.table_call(self.plan.tables.instances, "delete", &[id])?;
        Ok(())
    }
}

pub(super) fn tick_container(h: &Heap, owner: V, delta: V) -> R {
    advance_container(h, owner, deltas(h, delta)?)
}

pub(super) fn advance_container(h: &Heap, owner: V, deltas: Deltas) -> R {
    let container = Container::new(h, owner);
    container.advance_cooldowns(deltas.elapsed(Clock::Default))?;
    domain::tick(&container, deltas)?;
    Ok(V::U)
}

pub(super) fn recycle_finished(h: &Heap, owner: V) -> R {
    if let Some(plan) = with_plan(h, owner, |plan| plan.pending.get().then(|| Rc::clone(plan))) {
        domain::recycle_finished(&Container { h, owner, plan })?;
    }
    Ok(V::U)
}

pub(super) fn recycle_member(h: &Heap, owner: V, index: V, member: V) -> R {
    domain::recycle_member(&Container::new(h, owner), index.number() as usize, member)?;
    Ok(V::U)
}

// 直接调用容器时仍接受任意回调。定义入口只保存调用所需的数据，不再分配两个闭包。
#[derive(Clone, Copy)]
pub(super) enum Hooks<'a> {
    Direct {
        after: V,
        before: V,
    },
    Applied {
        bindings: &'a buff_tick::Target,
        event: V,
    },
}

struct Add<'a> {
    container: Container<'a>,
    definition: V,
    source: V,
    options: V,
    hooks: Hooks<'a>,
}

impl Application for Add<'_> {
    type Buff = V;
    type Key = V;
    type Error = V;

    fn immune(&self) -> Result<bool, V> {
        let h = self.container.h;
        if h.truth(read::ignore_tag_immune(h, self.definition)?) {
            return Ok(false);
        }
        let tags = read::apply_tags(h, self.definition)?;
        if tags.is_nullish() {
            return Ok(false);
        }
        let options = h.fixed(self.container.owner, container::OPTIONS);
        for i in 0..h.collection_len(tags) {
            if !h.array_has(tags, i) {
                continue;
            }
            let rules = read::tag_predefine(h, options)?;
            if !rules.is_nullish()
                && port::call::can_add_tag(h, rules)?.invoke(
                    h,
                    rules,
                    &[self.container.owner, h.array_get(tags, i)],
                )? == V::F
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn stacking_key(&self) -> R {
        let h = self.container.h;
        let key = read::stacking_key(h, self.definition)?;
        if key.is_nullish() {
            read::id(h, self.definition)
        } else {
            Ok(key)
        }
    }

    fn admit_cooldown(&self, key: V) -> Result<bool, V> {
        let h = self.container.h;
        let setting = read::adding_cooldown_seconds(h, self.definition)?;
        if setting == V::U {
            return Ok(true);
        }
        let table = self.container.plan.tables.cooldowns;
        let active = h.map_value(table, key);
        if !h.truth(read::ignore_adding_cooldown(h, self.definition)?) && !active.is_nullish() {
            for i in 0..h.collection_len(active) {
                if domain::active_cooldown(h.num(h.array_get(active, i))) {
                    return Ok(false);
                }
            }
        }
        // 黑板赋值在解析固定值和黑板值之前都必须执行。
        let initial = read::blackboard(h, self.definition)?;
        let source = container::source_entity_blackboard(h, self.container.owner, &[self.source])?;
        let board = events::new_action_blackboard(h, &[initial, source])?;
        let overrides = if self.options.is_nullish() {
            V::U
        } else {
            read::blackboard_values(h, self.options)?
        };
        port::action_blackboard::assign(h, board, &[overrides])?;
        let seconds = if setting.is_num() {
            setting
        } else {
            port::action_blackboard::get_number(h, board, &[read::blackboard_key(h, setting)?])?
        };
        if !seconds.is_num() || !seconds.number().is_finite() {
            let id = h.string(read::id(h, self.definition)?);
            return Err(h.error(&format!(
                "buff '{id}' adding cooldown must resolve to a finite number"
            )));
        }
        if domain::active_cooldown(seconds.number()) {
            let values = if active.is_nullish() {
                h.array(vec![seconds])
            } else {
                h.array_set(active, h.collection_len(active), seconds)?;
                active
            };
            h.table_call(table, "set", &[key, values])?;
        }
        Ok(true)
    }

    fn before_stack(&self) -> Result<(), V> {
        let h = self.container.h;
        match self.hooks {
            Hooks::Direct { before, .. } => {
                if !before.is_nullish() {
                    h.call(before, V::U, &[])?;
                }
            }
            Hooks::Applied { bindings, event } => {
                if let Some(before) = bindings.before_applied {
                    before.invoke(h, &[event])?;
                }
                if let Some(added) = bindings.before_stack {
                    added.invoke(h, &[event])?;
                }
            }
        }
        Ok(())
    }

    fn stack(&self, key: V) -> Result<Option<V>, V> {
        let h = self.container.h;
        let groups = self.container.plan.tables.groups;
        let mut group = h.map_value(groups, key);
        if group == V::U {
            let state =
                port::create_buff_stacking_state(h, &[read::stacking_type(h, self.definition)?])?;
            group = events::new_buff_stacking_group(h, &[self.container.owner, key, state])?;
            h.table_call(groups, "set", &[key, group])?;
            h.table_call(
                self.container.plan.tables.stacking_groups,
                "set",
                &[key, state],
            )?;
        }
        let buff = port::buff_stacking_group::stack(
            h,
            group,
            &[self.definition, self.source, self.options],
        )?;
        Ok((buff != V::NULL).then_some(buff))
    }

    fn publish_if_new(&self, buff: V) -> Result<(), V> {
        let h = self.container.h;
        let id = h.fixed(buff, buff::INSTANCE_ID);
        if h.map_value(self.container.plan.tables.bindings, id) == V::U {
            let ids = self.container.plan.tables.member_ids;
            h.array_set(ids, h.collection_len(ids), id)?;
            container::bind_member(h, self.container.owner, &[buff])?;
        }
        Ok(())
    }

    fn after_published(&self, buff: V) -> Result<(), V> {
        let h = self.container.h;
        match self.hooks {
            Hooks::Direct { after, .. } => {
                if !after.is_nullish() {
                    h.call(after, V::U, &[buff])?;
                }
            }
            Hooks::Applied { bindings, event } => {
                if let Some(applied) = bindings.applied {
                    applied.invoke(h, &[event, buff])?;
                }
                if let Some(output) = bindings.output {
                    let payload = h.spread(h.object(&[]), event)?;
                    h.define(payload, port::keys::BUFF, buff);
                    output.invoke(h, &[payload])?;
                }
            }
        }
        Ok(())
    }

    fn apply_keywords(&self) -> Result<(), V> {
        let h = self.container.h;
        let mut index = 0;
        while let Some(at) = h.buff_states(|states| self.container.plan.next_keyword(states, index))
        {
            let active = h.array_get(self.container.plan.tables.members, at);
            buff::apply_keyword_enhancements(h, active, &[read::id(h, self.definition)?])?;
            index = at + 1;
        }
        Ok(())
    }
}

pub(super) fn add(
    h: &Heap,
    owner: V,
    definition: V,
    source: V,
    options: V,
    after: V,
    before: V,
) -> R {
    add_with(
        h,
        owner,
        definition,
        source,
        options,
        Hooks::Direct { after, before },
    )
}

pub(super) fn add_with(
    h: &Heap,
    owner: V,
    definition: V,
    source: V,
    options: V,
    hooks: Hooks<'_>,
) -> R {
    let request = Add {
        container: Container::new(h, owner),
        definition,
        source,
        options,
        hooks,
    };
    Ok(domain::add(&request)?.unwrap_or(V::NULL))
}
