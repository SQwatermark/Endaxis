//! 借用正式战斗账本中的数据。所有数值写回同一个对象，切面与恢复沿用 TS 的资源索引和限制句柄。
//! 回能倍率、上限和失衡回调都可能重入，不跨调用缓存属性或保留可变借用。
use super::super::battle::resources as rules;
use super::resource_records as shape;
use super::resources_ports as port;
use super::{Data, Heap, R, V};
use crate::battle::timers::Timer;
use port::{keys as k, read, write};
pub(super) use rules::HealthDamage;
use rules::{Change, DashEnergy, Modifiers, Recovery, Resources, Vitals};

// 两种账本都由本内核创建，恢复切面时保留其原生类型和子对象身份。
// 只在不调用外部逻辑的数值更新期间借用，不跨事件发布持有可变引用。
#[inline]
fn resources<T>(h: &Heap, id: V, read: impl FnOnce(&Resources<V>) -> T) -> T {
    h.read(id, |data| {
        let Data::Resources(state) = data else {
            unreachable!("combat resource state")
        };
        read(state)
    })
}

#[inline]
fn update_resources<T>(h: &Heap, id: V, write: impl FnOnce(&mut Resources<V>) -> T) -> T {
    h.write(id, |data| {
        let Data::Resources(state) = data else {
            unreachable!("combat resource state")
        };
        write(state)
    })
}

#[inline]
pub(super) fn vitals<T>(h: &Heap, id: V, read: impl FnOnce(&Vitals<V>) -> T) -> T {
    h.read(id, |data| {
        let Data::Vitals(state) = data else {
            unreachable!("combat vitals state")
        };
        read(state)
    })
}

#[inline]
fn update_vitals<T>(h: &Heap, id: V, write: impl FnOnce(&mut Vitals<V>) -> T) -> T {
    h.write(id, |data| {
        let Data::Vitals(state) = data else {
            unreachable!("combat vitals state")
        };
        write(state)
    })
}

fn error(h: &Heap, kind: V, message: &str) -> V {
    let e = h.error(message);
    h.define(e, k::NAME, kind);
    e
}

fn range(h: &Heap, message: &str) -> V {
    error(h, k::RANGE_ERROR, message)
}

fn finite(h: &Heap, value: V, label: &str) -> Result<f64, V> {
    if !value.number().is_finite() {
        return Err(range(h, &format!("{label} must be a finite number")));
    }
    Ok(value.number())
}

fn nonnegative(h: &Heap, value: f64, label: &str) -> Result<f64, V> {
    if !value.is_finite() || value < 0.0 {
        return Err(range(
            h,
            &format!("{label} must be a non-negative finite number"),
        ));
    }
    Ok(value)
}

fn option(h: &Heap, object: V, get: fn(&Heap, V) -> R) -> R {
    if object == V::U {
        Ok(V::U)
    } else {
        get(h, object)
    }
}

fn resolve(h: &Heap, resolvers: V, get: fn(&Heap, V) -> R, id: V) -> R {
    let resolver = option(h, resolvers, get)?;
    if resolver.is_nullish() {
        Ok(V::U)
    } else {
        h.bind_callback(resolver, resolvers).invoke(h, &[id])
    }
}

// 同一属性内加法和乘法分别按注册顺序累加，返还过滤只作用于通用效率。
fn accumulate(h: &Heap, sums: &mut Modifiers, item: V) -> Result<(), V> {
    match read::operation(h, item)? {
        k::ADDITION => sums.addition += read::value(h, item)?.number(),
        k::MULTIPLIER => sums.multiplier += read::value(h, item)?.number(),
        _ => {}
    }
    Ok(())
}

fn efficiency(h: &Heap, state: V, settings: V, source: V, refund: bool) -> Result<(f64, f64), V> {
    let wanted = match source {
        k::NORMAL_ATTACK => Some(k::NORMAL_ATTACK_EFFICIENCY),
        k::POWER_ATTACK => Some(k::POWER_ATTACK_EFFICIENCY),
        _ => None,
    };
    let mut general = Modifiers::default();
    let mut specific = Modifiers::default();
    let items = read::modifiers(h, state)?;
    for i in 0..h.collection_len(items) {
        let item = h.array_get(items, i);
        let attr = read::attribute(h, item)?;
        if attr == k::GAIN_EFFICIENCY
            && (!refund || h.truth(read::apply_to_return_sp_gain(h, item)?))
        {
            accumulate(h, &mut general, item)?;
        } else if Some(attr) == wanted {
            accumulate(h, &mut specific, item)?;
        }
    }
    Ok((
        general.apply(read::base_gain_efficiency(h, settings)?.number()),
        specific.apply(1.0),
    ))
}

pub(super) fn resolve_shared_sp_gain(h: &Heap, state: V, settings: V, source: V, method: V) -> R {
    let (general, specific) = efficiency(h, state, settings, source, method == k::RETURN)?;
    Ok(h.record(
        shape::EFFICIENCY,
        &[
            V::num(general),
            V::num(specific),
            V::num(general * specific),
        ],
    ))
}

fn recovery_rate(h: &Heap, state: V, base: V) -> Result<f64, V> {
    if !base.number().is_finite() {
        return Err(error(
            h,
            k::TYPE_ERROR,
            "shared SP recovery base value must be finite",
        ));
    }
    let mut sum = Modifiers::default();
    let items = read::modifiers(h, state)?;
    for i in 0..h.collection_len(items) {
        accumulate(h, &mut sum, h.array_get(items, i))?;
    }
    Ok(sum.apply(base.number()))
}

pub(super) fn resolve_shared_sp_recovery(h: &Heap, state: V, base: V) -> R {
    recovery_rate(h, state, base).map(V::num)
}

fn change_fields(change: Change) -> [V; 5] {
    [
        V::num(change.base),
        V::num(change.requested),
        V::num(change.actual()),
        V::num(change.previous),
        V::num(change.current),
    ]
}

fn sp_receipt(h: &Heap, change: Change, kind: V) -> V {
    let [base, requested, actual, previous, current] = change_fields(change);
    h.record(
        shape::SP,
        &[base, requested, actual, previous, current, kind],
    )
}

pub(super) fn gain_sp(h: &Heap, state: V, settings: V, value: V, kind: V, source: V) -> R {
    let value = nonnegative(h, value.number(), "sp gain")?;
    let kind = if kind == V::U { k::GAIN } else { kind };
    let refund = kind == k::REFUND;
    let scale = if source == V::U {
        1.0
    } else {
        let (base, specific) = efficiency(
            h,
            resources(h, state, |s| s.shared_sp_gain_modifiers),
            settings,
            source,
            refund,
        )?;
        base * specific
    };
    let change = update_resources(h, state, |s| s.gain(value, scale, refund));
    Ok(sp_receipt(h, change, kind))
}

// 暂停时不能读取或校验恢复量。模拟入口只为非零变化生成回执，不构造每帧的中间 SpChange。
fn recover(h: &Heap, state: V, delta: V) -> Result<Option<Change>, V> {
    let delta = nonnegative(h, delta.number(), "sp recovery delta")?;
    match resources(h, state, |s| s.recovery(delta)) {
        Recovery::Paused(remaining) => {
            update_resources(h, state, |s| s.sp_recovery_pause_remaining = remaining);
            Ok(None)
        }
        Recovery::Active(modifiers, base) => {
            let rate = recovery_rate(h, modifiers, V::num(base))?;
            let requested = nonnegative(h, rate * delta, "sp gain")?;
            Ok(Some(update_resources(h, state, |s| s.recover(requested))))
        }
    }
}

pub(super) fn advance_in_combat_sp_recovery(h: &Heap, state: V, _settings: V, delta: V) -> R {
    let change = if let Some(change) = recover(h, state, delta)? {
        change
    } else {
        let balance = resources(h, state, |s| s.sp);
        Change {
            base: 0.0,
            requested: 0.0,
            previous: balance,
            current: balance,
        }
    };
    Ok(sp_receipt(h, change, k::GAIN))
}

pub(super) fn advance(h: &Heap, owner: V, delta: V) -> R {
    use port::combat_resource_runtime as runtime;
    let clock = h.fixed(owner, runtime::CLOCK);
    let frame = shape::frame(h, clock)?;
    if frame.number() <= 0.0 {
        return Ok(V::U);
    }
    let state = h.fixed(
        h.fixed(owner, runtime::RESOURCES),
        port::combat_resources::RUNTIME_STATE,
    );
    let Some(change) = recover(h, state, delta)? else {
        return Ok(V::U);
    };
    if change.actual() == 0.0 {
        return Ok(V::U);
    }
    let [base, requested, actual, previous, current] = change_fields(change);
    let data = h.record(
        shape::SP_DATA,
        &[
            k::TEAM,
            base,
            requested,
            actual,
            previous,
            current,
            k::GAIN,
            k::AUTO_RECOVERY,
        ],
    );
    let receipt = h.fixed(owner, runtime::RECEIPT);
    let time = shape::time(h, clock)?;
    if shape::record_team(h, receipt, frame, time, k::SP_CHANGED, data)? {
        return Ok(V::U);
    }
    let entry = h.record(shape::RECEIPT, &[frame, time, k::SP_CHANGED, data]);
    port::call::record(h, receipt)?
        .bind(h, receipt)
        .invoke(h, &[entry])?;
    Ok(V::U)
}

fn operator(h: &Heap, state: V, id: V) -> R {
    let member = h.map_value(resources(h, state, |s| s.operators), id);
    if member == V::U {
        Err(h.error(&format!(
            "squad operator '{}' is not configured",
            h.string(id)
        )))
    } else {
        Ok(member)
    }
}

pub(super) fn get_ultimate_energy(h: &Heap, state: V, id: V) -> R {
    read::ultimate_energy(h, operator(h, state, id)?)
}

pub(super) fn get_max_ultimate_energy(h: &Heap, state: V, id: V, resolvers: V) -> R {
    let live = resolve(h, resolvers, read::max_ultimate_energy, id)?;
    let maximum = if live.is_nullish() {
        read::max_ultimate_energy(h, operator(h, state, id)?)?
    } else {
        live
    };
    finite(h, maximum, "maximum ultimate energy")?;
    Ok(maximum)
}

pub(super) fn try_set_ultimate_energy(
    h: &Heap,
    state: V,
    member: V,
    amount: V,
    maximum: V,
    tag: V,
) -> R {
    let restriction = read::allowed_ultimate_energy_recovery_tags(h, member)?;
    if !resources(h, state, |s| s.ultimate_energy_system_unlocked) {
        return Ok(V::F);
    }
    let balance = read::ultimate_energy(h, member)?.number();
    if amount.number() > balance
        && restriction != V::NULL
        && (tag == V::U || h.table_call(restriction, "has", &[tag])? == V::F)
    {
        return Ok(V::F);
    }
    if let Some(updated) = rules::set_energy(balance, amount.number(), maximum.number()) {
        write::ultimate_energy(h, member, V::num(updated))?;
        Ok(V::T)
    } else {
        Ok(V::F)
    }
}

pub(super) fn change_ultimate_energy(
    h: &Heap,
    state: V,
    resolvers: V,
    id: V,
    base: V,
    options: V,
) -> R {
    let amount = finite(h, base, "ultimate energy base value")?;
    let coefficient = option(h, options, read::coefficient)?;
    let coefficient = if coefficient.is_nullish() {
        1.0
    } else {
        finite(h, coefficient, "ultimate energy coefficient")?
    };
    let member = operator(h, state, id)?;
    let multiplier = if amount > 0.0 && !h.truth(option(h, options, read::ignore_gain_multiplier)?)
    {
        let live = resolve(h, resolvers, read::ultimate_energy_gain_multiplier, id)?;
        let multiplier = if live.is_nullish() {
            read::ultimate_energy_gain_multiplier(h, member)?
        } else {
            live
        };
        if !multiplier.number().is_finite() {
            return Err(range(
                h,
                &format!(
                    "operator '{}' ultimate energy gain multiplier must be a finite number",
                    h.string(id)
                ),
            ));
        }
        multiplier.number()
    } else {
        1.0
    };
    // 百分比计算和写入上限各读取一次属性，期间可能触发属性刷新。
    let percent_of = if h.truth(option(h, options, read::is_percent_value)?) {
        get_max_ultimate_energy(h, state, id, resolvers)?.number()
    } else {
        1.0
    };
    let requested = rules::energy_request(amount, multiplier, percent_of, coefficient);
    let previous = read::ultimate_energy(h, member)?;
    let maximum = get_max_ultimate_energy(h, state, id, resolvers)?;
    let tag = option(h, options, read::recovery_tag)?;
    let applied = try_set_ultimate_energy(
        h,
        state,
        member,
        V::num(previous.number() + requested),
        maximum,
        tag,
    )?;
    let current = read::ultimate_energy(h, member)?;
    let actual = V::num(current.number() - previous.number());
    Ok(h.record(
        shape::ENERGY,
        &[
            id,
            base,
            V::num(requested),
            applied,
            actual,
            previous,
            current,
        ],
    ))
}

pub(super) fn can_pay(h: &Heap, state: V, id: V, costs: V) -> R {
    for i in 0..h.collection_len(costs) {
        let cost = h.array_get(costs, i);
        let available = if read::resource(h, cost)? == k::SP {
            V::num(resources(h, state, |s| s.sp))
        } else {
            get_ultimate_energy(h, state, id)?
        };
        if !rules::affordable(available.number(), read::value(h, cost)?.number()) {
            return Ok(V::F);
        }
    }
    Ok(V::T)
}

pub(super) fn pay(h: &Heap, state: V, id: V, costs: V, options: V, resolvers: V) -> R {
    let force = h.truth(option(h, options, read::force_timeline_payment)?);
    if !force && can_pay(h, state, id, costs)? == V::F {
        return Ok(h.record(shape::PAYMENT, &[V::F, V::num(0.0), h.array(Vec::new())]));
    }
    let mut paid_sp = 0.0;
    let mut changes = Vec::with_capacity(h.collection_len(costs));
    for i in 0..h.collection_len(costs) {
        let cost = h.array_get(costs, i);
        let amount = read::value(h, cost)?.number();
        if read::resource(h, cost)? == k::SP {
            let Some((change, non_returned)) = update_resources(h, state, |s| s.pay(amount, force))
            else {
                continue;
            };
            paid_sp = non_returned;
            let [base, requested, actual, previous, current] = change_fields(change);
            changes.push(h.record(
                shape::SP_COST,
                &[k::SP, base, requested, actual, previous, current],
            ));
        } else {
            // 终结技能量 Setter 拒绝小额写入时仍保留费用回执和支付成功标志。
            let member = operator(h, state, id)?;
            let previous = read::ultimate_energy(h, member)?;
            let balance = V::num(previous.number() - amount as f32 as f64);
            let maximum = get_max_ultimate_energy(h, state, id, resolvers)?;
            let applied = try_set_ultimate_energy(h, state, member, balance, maximum, V::U)?;
            let current = get_ultimate_energy(h, state, id)?;
            let actual = V::num(current.number() - previous.number());
            changes.push(h.record(
                shape::ENERGY_COST,
                &[
                    k::ULTIMATE_ENERGY,
                    id,
                    V::num(-amount),
                    V::num(-amount),
                    applied,
                    actual,
                    previous,
                    current,
                ],
            ));
        }
    }
    Ok(h.record(shape::PAYMENT, &[V::T, V::num(paid_sp), h.array(changes)]))
}

pub(super) fn gain_squad_ultimate_energy_from_skill_cost(
    h: &Heap,
    state: V,
    resolvers: V,
    source: V,
    cost: V,
    coefficient: V,
) -> R {
    let cost = nonnegative(h, cost.number(), "nonReturnedSpCost")?;
    let coefficient = finite(h, coefficient, "coefficient")?;
    operator(h, state, source)?;
    let (squad, config) = resources(h, state, |s| (s.squad, s.normal_skill_ultimate_energy));
    let mut results = Vec::with_capacity(h.collection_len(squad));
    for i in 0..h.collection_len(squad) {
        let id = read::operator_id(h, h.array_get(squad, i))?;
        let gain = if id == source {
            read::self_gain_per_sp(h, config)?
        } else {
            read::other_gain_per_sp(h, config)?
        };
        let base = rules::squad_energy(coefficient, cost, gain.number());
        results.push(change_ultimate_energy(
            h,
            state,
            resolvers,
            id,
            V::num(base),
            V::U,
        )?);
    }
    Ok(h.array(results))
}

// 保留句柄目录和基础限制，当前许可只是一份按注册顺序合并后的副本。空集合与 null 含义不同。
pub(super) fn refresh_ultimate_energy_recovery_restriction(h: &Heap, state: V, id: V) -> R {
    let member = operator(h, state, id)?;
    let (base, handles) = resources(h, state, |s| {
        (
            s.base_ultimate_recovery_restrictions,
            s.ultimate_recovery_restriction_handles,
        )
    });
    let base = h.map_value(base, id);
    let mut allowed = if base == V::NULL {
        V::NULL
    } else {
        h.collection_new("Set", &[base])?
    };
    let mut entries = h.local_iter(handles)?;
    while let Some((_, entry)) = h.local_pair(&mut entries)? {
        if read::operator_id(h, entry)? != id {
            continue;
        }
        if allowed == V::NULL {
            allowed = h.collection_new("Set", &[])?;
        }
        let mut tags = h.local_iter(read::allowed(h, entry)?)?;
        while let Some(tag) = h.local_next(&mut tags)? {
            h.table_call(allowed, "add", &[tag])?;
        }
    }
    write::allowed_ultimate_energy_recovery_tags(h, member, allowed)?;
    Ok(V::U)
}

fn read_dash(h: &Heap, owner: V) -> Result<(V, DashEnergy), V> {
    let state = resources(
        h,
        h.fixed(owner, port::combat_resources::RUNTIME_STATE),
        |s| s.dash_energy,
    );
    let capacity = read::capacity(h, state)?;
    Ok((
        state,
        DashEnergy {
            spent: read::spent(h, state)?.number(),
            overdraft: h.truth(read::in_overdraft(h, state)?),
            capacity: (capacity != V::NULL).then(|| capacity.number()),
        },
    ))
}

pub(super) fn consume_dash_energy(h: &Heap, owner: V) -> R {
    let (state, mut dash) = read_dash(h, owner)?;
    let accepted = dash.consume();
    if accepted {
        write::spent(h, state, V::num(dash.spent))?;
        write::in_overdraft(h, state, V::bool(dash.overdraft))?;
    }
    Ok(h.record(
        shape::DASH,
        &[V::bool(accepted), V::bool(dash.capacity.is_some())],
    ))
}

pub(super) fn recover_dash_energy(h: &Heap, owner: V, amount: V, allow: V) -> R {
    nonnegative(h, amount.number(), "dash energy recovery")?;
    let (state, mut dash) = read_dash(h, owner)?;
    let previous = V::num(dash.spent);
    let was_overdrawn = dash.overdraft;
    let actual = dash.recover(amount.number(), h.truth(allow));
    if !was_overdrawn || h.truth(allow) {
        if h.truth(allow) {
            write::in_overdraft(h, state, V::F)?;
        }
        write::spent(h, state, V::num(dash.spent))?;
    }
    Ok(h.record(
        shape::DASH_RECOVERY,
        &[
            amount,
            V::num(actual),
            previous,
            V::num(dash.spent),
            dash.capacity.map_or(V::NULL, V::num),
            V::bool(was_overdrawn),
            V::bool(dash.overdraft),
        ],
    ))
}

fn health_floor(h: &Heap, state: V) -> Result<f64, V> {
    let floors = vitals(h, state, |s| s.health_floors);
    if h.collection_len(floors) == 0 {
        return Ok(0.0);
    }
    let mut highest: f64 = 0.0;
    let mut entries = h.local_iter(floors)?;
    while let Some((_, floor)) = h.local_pair(&mut entries)? {
        highest = highest.max(floor.number());
    }
    Ok(highest)
}

pub(super) fn register_vitals_health_floor(h: &Heap, state: V, value: V) -> R {
    let amount = nonnegative(h, value.number(), "health floor")?;
    let (id, maximum, floors) = update_vitals(h, state, |s| {
        let id = s.next_health_floor_id;
        s.next_health_floor_id += 1.;
        (V::num(id), s.max_health, s.health_floors)
    });
    h.table_call(floors, "set", &[id, V::num(amount.min(maximum))])?;
    Ok(id)
}

pub(super) fn remove_vitals_health_floor(h: &Heap, state: V, id: V) -> R {
    h.table_call(vitals(h, state, |s| s.health_floors), "delete", &[id])?;
    Ok(V::U)
}

pub(super) fn vitals_state(h: &Heap, owner: V) -> R {
    // CombatVitals.bind 恢复时用 defineProperty 写入只读 runtimeState。
    read::runtime_state(h, owner)
}

fn damage(h: &Heap, state: V, value: V) -> Result<HealthDamage, V> {
    if !value.number().is_finite() {
        return Err(range(h, "damage must be finite"));
    }
    let floor = health_floor(h, state)?;
    Ok(update_vitals(h, state, |s| {
        s.lose_health(value.number(), floor)
    }))
}

pub(super) fn take_vitals_damage(h: &Heap, state: V, value: V) -> R {
    let d = damage(h, state, value)?;
    Ok(h.record(
        shape::DAMAGE,
        &[
            V::num(d.requested),
            V::num(d.actual),
            V::num(d.previous),
            V::num(d.current),
        ],
    ))
}

pub(super) fn heal_vitals(h: &Heap, state: V, value: V) -> R {
    if !value.number().is_finite() {
        return Err(range(h, "healing must be finite"));
    }
    let requested = value.number().max(0.);
    let (previous, current) = update_vitals(h, state, |s| s.heal(requested));
    let actual = current - previous;
    Ok(h.record(
        shape::HEAL,
        &[
            V::num(requested),
            V::num(actual),
            V::num(requested - actual),
            V::num(previous),
            V::num(current),
        ],
    ))
}

fn notify_health(h: &Heap, owner: V, args: &[V]) -> R {
    let notify = read::health_changed(h, owner)?;
    if !notify.is_nullish() {
        h.bind_callback(notify, owner).invoke(h, args)?;
    }
    Ok(V::U)
}

// 先发布回执再通知观察者。若期间有递归扣血，仍按外层这次变化的前后值决定是否通知。
fn publish_health(h: &Heap, owner: V, result: V, record: V) -> R {
    if !record.is_nullish() {
        h.bind_callback(record, V::U).invoke(h, &[result])?;
    }
    if read::current_health(h, result)?.number() != read::previous_health(h, result)?.number() {
        notify_health(h, owner, &[])?;
    }
    Ok(result)
}

// 命中逻辑和账本直接共享数值结果，只有翻译自 TS 的其他调用者要求返回对象。
pub(super) fn take_damage_with(
    h: &Heap,
    owner: V,
    value: V,
    record: impl FnOnce(HealthDamage) -> R,
) -> Result<HealthDamage, V> {
    let result = damage(h, vitals_state(h, owner)?, value)?;
    record(result)?;
    if result.current != result.previous {
        notify_health(h, owner, &[])?;
    }
    Ok(result)
}

pub(super) fn take_damage(h: &Heap, owner: V, value: V, record: V) -> R {
    let result = take_vitals_damage(h, vitals_state(h, owner)?, value)?;
    publish_health(h, owner, result, record)
}

pub(super) fn heal(h: &Heap, owner: V, value: V, record: V) -> R {
    let result = heal_vitals(h, vitals_state(h, owner)?, value)?;
    publish_health(h, owner, result, record)
}

fn check_maxima(h: &Heap, name: &str, maximum: V, previous: V) -> Result<(), V> {
    if [maximum, previous]
        .iter()
        .any(|v| !v.number().is_finite() || v.number() < 0.0)
    {
        return Err(range(
            h,
            &format!("maximum {name} must be finite and non-negative"),
        ));
    }
    Ok(())
}

pub(super) fn synchronize_max_health(h: &Heap, owner: V, maximum: V, previous: V) -> R {
    check_maxima(h, "health", maximum, previous)?;
    let state = read::runtime_state(h, owner)?;
    let floor = health_floor(h, state)?;
    let before = update_vitals(h, state, |s| {
        s.change_max_health(maximum.number(), previous.number(), floor)
    });
    let notify = read::health_changed(h, owner)?;
    if !notify.is_nullish() {
        let event = h.record(shape::PREVIOUS_HEALTH, &[V::num(before), previous]);
        h.bind_callback(notify, owner).invoke(h, &[event])?;
    }
    Ok(V::U)
}

pub(super) fn synchronize_max_poise(h: &Heap, owner: V, maximum: V, previous: V) -> R {
    check_maxima(h, "poise", maximum, previous)?;
    update_vitals(h, vitals_state(h, owner)?, |s| {
        s.change_max_poise(maximum.number(), previous.number())
    })
    .ok_or_else(|| range(h, "scaled poise must be finite"))?;
    Ok(V::U)
}

pub(super) fn has_vitals_poise(h: &Heap, state: V) -> R {
    Ok(V::bool(vitals(h, state, Vitals::has_poise)))
}

pub(super) fn broken_poise_knot_count(h: &Heap, owner: V) -> R {
    Ok(knot_count(h, vitals_state(h, owner)?))
}

pub(super) fn knot_count(h: &Heap, state: V) -> V {
    let (maximum, current, thresholds) = vitals(h, state, |s| {
        (s.max_poise, s.poise, s.poise_knot_thresholds)
    });
    if !rules::has_poise(maximum) {
        return V::num(0.);
    }
    let ratio = 1. - current / maximum;
    let count = (0..h.collection_len(thresholds))
        .filter(|&i| rules::knot_broken(ratio, h.array_get(thresholds, i).number()))
        .count();
    V::num(count as f64)
}

pub(super) fn apply_vitals_poise_delta(h: &Heap, state: V, delta: V) -> R {
    update_vitals(h, state, |s| s.apply_delta(delta.number()))
        .map(V::num)
        .ok_or_else(|| range(h, "poise delta must be finite"))
}

// 两个只读引用均来自 createPeriodicTimerState。检查无效计时器时不借用可变状态。
#[inline]
fn timer(h: &Heap, handle: V) -> Timer {
    h.read(handle, |d| {
        let Data::Timer(t) = d else {
            unreachable!("vitals periodic timer")
        };
        *t
    })
}

#[inline]
fn edit_timer<T>(h: &Heap, handle: V, op: impl FnOnce(&mut Timer) -> T) -> T {
    h.write(handle, |d| {
        let Data::Timer(t) = d else {
            unreachable!("vitals periodic timer")
        };
        op(t)
    })
}

pub(super) fn recovering(h: &Heap, handle: V) -> bool {
    let t = timer(h, handle);
    t.valid() && !t.ready()
}

pub(super) fn in_vitals_poise_recovery(h: &Heap, state: V) -> R {
    Ok(V::bool(recovering(
        h,
        vitals(h, state, |s| s.poise_recovery_timer),
    )))
}

pub(super) fn begin_vitals_poise_break(h: &Heap, state: V) -> R {
    let Some((recovery, end, period)) = vitals(h, state, |s| {
        (s.has_poise() && rules::can_break(s.poise)).then(|| {
            (
                s.poise_recovery_timer,
                s.poise_broken_end_timer,
                s.poise_recovery_time * s.poise_recovery_time_multiplier,
            )
        })
    }) else {
        return Ok(V::F);
    };
    if recovering(h, recovery) {
        return Ok(V::F);
    }
    if period > 0. {
        edit_timer(h, recovery, |t| t.reset(period, true));
    }
    edit_timer(h, end, Timer::invalidate);
    update_vitals(h, state, |s| s.has_poise_broken_tag = true);
    Ok(V::T)
}

fn finish_timer(h: &Heap, handle: V, delta: f64) -> Result<bool, V> {
    if !timer(h, handle).valid() {
        return Ok(false);
    }
    edit_timer(h, handle, |t| {
        let finished = t.update(delta)?;
        if finished {
            t.invalidate();
        }
        Ok::<_, &'static str>(finished)
    })
    .map_err(|message| h.error(message))
}

fn tick(
    h: &Heap,
    state: V,
    delta: f64,
    mut publish: impl FnMut(V) -> Result<(), V>,
) -> Result<(), V> {
    let (recovery, end, stopped) = vitals(h, state, |s| {
        (
            s.poise_recovery_timer,
            s.poise_broken_end_timer,
            s.stop_poise_recovery,
        )
    });
    if !stopped && finish_timer(h, recovery, delta)? {
        let delay = update_vitals(h, state, Vitals::recover_poise);
        if delay > 0. {
            edit_timer(h, end, |t| t.reset(delay, true));
        }
        publish(k::POISE_RECOVERED)?;
    }
    // 恢复回调会同步更改计时器。回调完成后仍使用本帧完整增量推进结束时间。
    if finish_timer(h, end, delta)? {
        update_vitals(h, state, |s| s.has_poise_broken_tag = false);
        publish(k::POISE_BROKEN_TAG_ENDED)?;
    }
    Ok(())
}

pub(super) fn tick_vitals(h: &Heap, state: V, delta: V, on_transition: V) -> R {
    let callback = h.bind_callback(on_transition, V::U);
    let mut events = Vec::new();
    tick(h, state, delta.number(), |event| {
        events.push(event);
        if !on_transition.is_nullish() {
            callback.invoke(h, &[event])?;
        }
        Ok(())
    })?;
    Ok(h.array(events))
}

pub(super) fn advance_vitals(h: &Heap, owner: V, delta: V) -> R {
    use port::combat_vitals_runtime as runtime;
    let delta = nonnegative(h, delta.number(), "combat vitals delta seconds")?;
    let deps = h.fixed(owner, runtime::DEPENDENCIES);
    let state = vitals_state(h, read::vitals(h, deps)?)?;
    tick(h, state, delta, |event| {
        runtime::publish(h, owner, &[event]).map(drop)
    })?;
    Ok(V::U)
}
