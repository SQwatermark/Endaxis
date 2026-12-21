//! CombatAttributeSet 和 CombatBuff 持有同一个修正对象。更新批次内不能发布中间值，
//! 移除仍按对象身份匹配，修正列表与切面保持共享。
use super::{
    buff_attribute_fields as shape,
    buff_attributes_ports::{
        self as port, call, combat_attribute_set as set, keys as k, read, write,
    },
    buffs_ports::{combat_buff as buff, combat_buff_container as container},
    *,
};
use crate::attribute_bridge::{self, Layouts};
use crate::battle::attributes::{self, ChangeObserver, Stage};

const LAYOUTS: Layouts = Layouts {
    modifier: shape::MODIFIER,
    values: shape::VALUES,
};

#[inline]
fn read_attribute(h: &Heap, owner: V, attribute: V, stage: Stage, filter: V, additional: V) -> R {
    let mask = if filter == V::U {
        shape::ALL
    } else {
        h.int(filter)
    };
    attribute_bridge::read_set(
        h,
        h.fixed(owner, set::STATE),
        attribute,
        stage,
        mask,
        additional,
        LAYOUTS,
    )
}

pub(super) fn has(h: &Heap, owner: V, attribute: V) -> R {
    h.table_call(
        read::raw_values(h, h.fixed(owner, set::STATE))?,
        "has",
        &[attribute],
    )
}

pub(super) fn get(h: &Heap, owner: V, attribute: V, filter: V) -> R {
    read_attribute(h, owner, attribute, Stage::Final, filter, V::U)
}

pub(super) fn get_armed(h: &Heap, owner: V, attribute: V, filter: V) -> R {
    read_attribute(h, owner, attribute, Stage::Armed, filter, V::U)
}

/// 伤害回执没有来源筛选，结算后还需保留每一个槽位。
pub(super) fn modifier_slot_values(h: &Heap, owner: V, attribute: V) -> Result<[V; 8], V> {
    let state = h.fixed(owner, set::STATE);
    let mut sum = attributes::ModifierValues::default();
    let list = h.map_value(read::modifiers_by_attribute(h, state)?, attribute);
    if !list.is_nullish() {
        for index in 0..h.collection_len(list) {
            let values = read::values(h, h.array_get(list, index))?;
            sum.accumulate(attribute_bridge::values(h, values, LAYOUTS)?);
        }
    }
    let definition = h.map_value(read::definitions(h, state)?, attribute);
    if !definition.is_nullish() {
        let value = |item: V, default| {
            if item.is_nullish() {
                default
            } else {
                h.num(item)
            }
        };
        sum.base_addition += value(fields::other_attribute_base_addition(h, definition)?, 0.);
        sum.base_final_multiplier *= value(
            fields::other_attribute_base_final_multiplier(h, definition)?,
            1.,
        );
        sum.final_multiplier *= value(fields::other_attribute_final_multiplier(h, definition)?, 1.);
    }
    Ok([
        sum.addition,
        sum.multiplier,
        sum.final_addition,
        sum.final_multiplier,
        sum.base_addition,
        sum.base_multiplier,
        sum.base_final_addition,
        sum.base_final_multiplier,
    ]
    .map(V::num))
}

pub(super) fn get_with_additional_modifiers(h: &Heap, owner: V, attribute: V, values: V) -> R {
    for i in 0..h.collection_len(values) {
        let v = h.array_get(values, i);
        if h.known_instance(v, shape::VALUES)
            && LAYOUTS
                .slots(h, v)
                .is_some_and(|items| items.iter().all(|item| item.number().is_finite()))
        {
            continue;
        }
        // 额外的自有字段也参与原始 Object.entries 校验。
        for (name, item) in h.entries(v)? {
            if !item.is_num() || !item.number().is_finite() {
                return Err(invalid(
                    h,
                    &format!("attribute modifier {} must be finite", h.string(name)),
                ));
            }
        }
    }
    read_attribute(h, owner, attribute, Stage::Final, V::U, values)
}

/// 复用目标的各张表。修正列表独立，修正对象仍然与来源共享，原值覆盖栈只清空。
pub(super) fn clone_combat_attributes(h: &Heap, source: V, target: V) -> R {
    if source == target {
        return Err(h.error("attribute clone requires a distinct target"));
    }
    let raw = read::raw_values(h, target)?;
    h.table_call(raw, "clear", &[])?;
    h.table_call(read::raw_overrides(h, target)?, "clear", &[])?;
    h.table_call(read::raw_beneath_overrides(h, target)?, "clear", &[])?;
    h.copy_map_into(raw, read::raw_values(h, source)?)?;
    let definitions = read::definitions(h, target)?;
    h.table_call(definitions, "clear", &[])?;
    h.copy_map_into(definitions, read::definitions(h, source)?)?;
    let modifiers = read::modifiers_by_attribute(h, target)?;
    h.table_call(modifiers, "clear", &[])?;
    let mut cursor = h.local_iter(read::modifiers_by_attribute(h, source)?)?;
    while let Some((key, list)) = h.local_pair(&mut cursor)? {
        h.table_call(modifiers, "set", &[key, h.array(h.array_values(list))])?;
    }
    let instant = read::instant_modifiers(h, source)?;
    let copy = if h.truth(instant) {
        h.collection_new("Set", &[instant])?
    } else {
        instant
    };
    write::instant_modifiers(h, target, copy)?;
    Ok(V::U)
}

/// 以成员登记顺序输出各层和各槽。只认容器里登记的同一个修正对象。
fn active_modifiers(
    h: &Heap,
    state: V,
    mut visit: impl FnMut(V, V, V, V) -> Result<(), V>,
) -> Result<(), V> {
    let table = read::modifiers_by_attribute(h, read::attributes(h, state)?)?;
    if h.collection_len(table) == 0 {
        return Ok(());
    }
    let ids = read::member_ids(h, state)?;
    let instances = read::instances(h, state)?;
    let identity = shape::identity();
    let mut i = 0;
    while i < h.collection_len(ids) {
        let item = h.map_value(instances, h.array_get(ids, i));
        i += 1;
        let list = read::modifiers(h, read::attributes(h, item)?)?;
        let mut j = 0;
        while j < h.collection_len(list) {
            let modifier = h.array_get(list, j);
            j += 1;
            let attribute = read::attribute(h, modifier)?;
            let bucket = h.map_value(table, attribute);
            if bucket.is_nullish() || !h.read(bucket, |d| {
                matches!(d,Data::Collection(Collection::Array(rows)) if rows.contains(&modifier))
            }) {continue;}
            let values = read::values(h, modifier)?;
            let slots = LAYOUTS.slots(h, values);
            for (index, slot) in shape::SLOTS.into_iter().enumerate() {
                let value = match &slots {
                    Some(items) => items[index],
                    None => h.get(values, slot)?,
                };
                if !h.eq(value, identity[index]) {
                    visit(item, attribute, slot, value)?;
                }
            }
        }
    }
    Ok(())
}

pub(super) fn map_active_buff_attributes(h: &Heap, state: V, project: V) -> R {
    let callback = h.bind_callback(project, V::U);
    let mut result = Vec::new();
    active_modifiers(h, state, |item, attribute, slot, value| {
        result.push(callback.invoke(h, &[item, attribute, slot, value])?);
        Ok(())
    })?;
    Ok(h.array(result))
}

pub(super) fn visit_active_modifiers(
    h: &Heap,
    owner: V,
    visit: impl FnMut(V, V, V, V) -> Result<(), V>,
) -> Result<(), V> {
    active_modifiers(h, h.fixed(owner, container::STATE), visit)
}

pub(super) fn project_modifier(
    h: &Heap,
    side: V,
    buff_state: V,
    attribute: V,
    slot: V,
    value: V,
) -> R {
    super::project_buff_modifier(h, side, &[buff_state, attribute, slot, value])
}

pub(super) fn capture_attribute_modifier_details(h: &Heap, owner: V, side: V) -> R {
    let mut result = Vec::new();
    visit_active_modifiers(h, owner, |item, attribute, slot, value| {
        result.push(project_modifier(h, side, item, attribute, slot, value)?);
        Ok(())
    })?;
    Ok(h.array(result))
}

fn invalid(h: &Heap, message: &str) -> V {
    let error = h.error(message);
    h.define(error, k::NAME, k::TYPE_ERROR);
    error
}

pub(super) fn attribute_modifier_values(h: &Heap, slot: V, value: V) -> R {
    if !value.is_num() || !value.number().is_finite() {
        return Err(invalid(h, "attribute modifier value must be finite"));
    }
    let mut values = shape::identity();
    if let Some(index) = shape::SLOTS.iter().position(|&key| key == slot) {
        values[index] = value;
        Ok(h.record(shape::VALUES, &values))
    } else {
        let record = h.record(shape::VALUES, &values);
        h.define(record, slot, value);
        Ok(record)
    }
}

pub(super) fn create_combat_attribute_modifier(
    h: &Heap,
    attribute: V,
    values: V,
    source: V,
    timing: V,
) -> R {
    let valid = |v: V| v.is_num() && v.number().is_finite();
    let canonical = values.is_ref() && h.read(values, |data| {
        matches!(data, Data::Record(shape::VALUES, items) if items.iter().copied().all(valid))
    });
    if !canonical {
        for key in shape::SLOTS {
            if !valid(h.get(values, key)?) {
                return Err(invalid(
                    h,
                    &format!("attribute modifier {} must be finite", h.string(key)),
                ));
            }
        }
    }
    Ok(h.record(shape::MODIFIER, &[attribute, values, source, timing]))
}

pub(super) fn add_combat_attribute_modifier(h: &Heap, state: V, modifier: V) -> R {
    let attribute = read::attribute(h, modifier)?;
    if h.table_call(read::definitions(h, state)?, "has", &[attribute])? != V::T {
        return Err(h.error(&format!(
            "attribute '{}' requires explicit native bounds",
            h.string(attribute)
        )));
    }
    let buckets = read::modifiers_by_attribute(h, state)?;
    let bucket = h.map_value(buckets, attribute);
    if bucket == V::U {
        h.table_call(buckets, "set", &[attribute, h.array(vec![modifier])])?;
    } else {
        h.write(bucket, |data| {
            let Data::Collection(Collection::Array(items)) = data else {
                unreachable!()
            };
            if !items.contains(&modifier) {
                items.push(modifier);
            }
        });
    }
    if read::source(h, modifier)? == V::num(shape::INSTANT) {
        let mut instant = read::instant_modifiers(h, state)?;
        if instant.is_nullish() {
            instant = h.collection_new("Set", &[])?;
            write::instant_modifiers(h, state, instant)?;
        }
        h.table_call(instant, "add", &[modifier])?;
    }
    Ok(V::U)
}

pub(super) fn remove_combat_attribute_modifier(h: &Heap, state: V, modifier: V) -> R {
    let buckets = read::modifiers_by_attribute(h, state)?;
    let attribute = read::attribute(h, modifier)?;
    let bucket = h.map_value(buckets, attribute);
    if bucket == V::U {
        return Ok(V::F);
    }
    let removed = h.write(bucket, |data| {
        let Data::Collection(Collection::Array(items)) = data else {
            unreachable!()
        };
        let index = items.iter().position(|&item| item == modifier)?;
        items.remove(index);
        Some(items.is_empty())
    });
    let Some(empty) = removed else {
        return Ok(V::F);
    };
    if empty {
        h.table_call(buckets, "delete", &[attribute])?;
    }
    if read::source(h, modifier)? == V::num(shape::INSTANT) {
        let instant = read::instant_modifiers(h, state)?;
        if !instant.is_nullish() {
            h.table_call(instant, "delete", &[modifier])?;
        }
    }
    Ok(V::T)
}

/// 句柄只在当前调用有效。重入时从同一个属性集读取批量标记和最新订阅。
struct AttributeSet<'a> {
    h: &'a Heap,
    owner: V,
    state: V,
    observers: V,
}

impl<'a> AttributeSet<'a> {
    fn new(h: &'a Heap, owner: V) -> Self {
        Self {
            h,
            owner,
            state: h.fixed(owner, set::STATE),
            observers: h.fixed(owner, set::OBSERVERS),
        }
    }

    fn update(&self, modifier: V, change: fn(&Heap, V, V) -> R) -> R {
        let attribute = read::attribute(self.h, modifier)?;
        let previous = self.before(attribute)?;
        let result = change(self.h, self.state, modifier)?;
        self.after(attribute, previous)?;
        Ok(result)
    }

    fn remove_all(&self, list: V) -> Result<(), V> {
        let mut index = 0;
        while index < self.h.collection_len(list) {
            self.update(
                self.h.array_get(list, index),
                remove_combat_attribute_modifier,
            )?;
            index += 1;
        }
        Ok(())
    }
}

impl ChangeObserver for AttributeSet<'_> {
    type Item = V;
    type Error = V;

    fn batching(&self) -> bool {
        self.h.fixed(self.owner, set::BATCHING) == V::T
    }
    fn set_batching(&self, active: bool) {
        self.h
            .write_fixed(self.owner, set::BATCHING, V::bool(active));
    }
    fn observers(&self) -> Vec<(V, V)> {
        self.h.collection_entries(self.observers)
    }
    fn before(&self, key: V) -> R {
        let h = self.h;
        if !self.batching()
            && h.map_value(self.observers, key) != V::U
            && has(h, self.owner, key)? == V::T
        {
            return get(h, self.owner, key, V::U);
        }
        Ok(V::U)
    }
    fn after(&self, key: V, previous: V) -> Result<(), V> {
        let h = self.h;
        let revision = h.num(h.fixed(self.owner, set::REVISION));
        h.write_fixed(self.owner, set::REVISION, V::num(revision + 1.));
        if previous != V::U {
            let value = get(h, self.owner, key, V::U)?;
            if !h.eq(value, previous) {
                let notify = h.map_value(self.observers, key);
                if !notify.is_nullish() {
                    h.call(notify, V::U, &[value, previous])?;
                }
            }
        }
        Ok(())
    }
}

pub(super) fn before_change(h: &Heap, owner: V, key: V) -> R {
    AttributeSet::new(h, owner).before(key)
}

pub(super) fn after_change(h: &Heap, owner: V, key: V, previous: V) -> R {
    AttributeSet::new(h, owner).after(key, previous)?;
    Ok(V::U)
}

pub(super) fn batch_changes(h: &Heap, owner: V, update: V) -> R {
    AttributeSet::new(h, owner).batch(|| h.call(update, V::U, &[]))
}

pub(super) fn add_modifier(h: &Heap, owner: V, modifier: V) -> R {
    AttributeSet::new(h, owner).update(modifier, add_combat_attribute_modifier)
}
pub(super) fn remove_modifier(h: &Heap, owner: V, modifier: V) -> R {
    AttributeSet::new(h, owner).update(modifier, remove_combat_attribute_modifier)
}

pub(super) fn clear_instant_modifiers(h: &Heap, owner: V) -> R {
    let attributes = AttributeSet::new(h, owner);
    let instant = read::instant_modifiers(h, attributes.state)?;
    if instant.is_nullish() || h.collection_len(instant) == 0 {
        return Ok(V::U);
    }
    attributes.batch(|| {
        let mut cursor = h.local_iter(instant)?;
        while let Some(item) = h.local_next(&mut cursor)? {
            attributes.update(item, remove_combat_attribute_modifier)?;
        }
        Ok(V::U)
    })
}

pub(super) fn create_attribute_modifiers(h: &Heap, owner: V) -> R {
    let definition = h.fixed(owner, buff::DEFINITION);
    let configs = read::attribute_modifiers(h, definition)?;
    let mut result = Vec::new();
    if configs.is_nullish() || h.collection_len(configs) == 0 {
        return Ok(h.array(result));
    }
    let id = read::id(h, definition)?;
    let blackboard = h.fixed(owner, buff::BLACKBOARD);
    let options = h.fixed(h.fixed(owner, buff::OWNER), container::OPTIONS);
    // 构造阶段 #tickHost 尚未赋值，层数直接取实例状态。
    let lifecycle = read::lifecycle(h, h.fixed(owner, buff::STATE))?;
    for i in 0..h.collection_len(configs) {
        if !h.array_has(configs, i) {
            continue;
        }
        let config = h.array_get(configs, i);
        let selector = read::attribute(h, config)?;
        let mut append = |attribute| -> Result<(), V> {
            let layers = h.num(read::enhance_count(h, lifecycle)?) as usize;
            for _ in 0..layers {
                let values = port::resolve_buff_attribute_modifier_values(
                    h,
                    &[id, read::values(h, config)?, blackboard],
                )?;
                let source = read::source(h, config)?;
                let source = if source.is_nullish() {
                    V::num(shape::BUFF)
                } else {
                    source
                };
                result.push(create_combat_attribute_modifier(
                    h,
                    attribute,
                    values,
                    source,
                    read::timing(h, config)?,
                )?);
            }
            Ok(())
        };
        if selector.is_str() {
            append(selector)?;
        } else {
            let resolve = call::resolve_attribute_selector(h, options)?;
            let list = if resolve.is_nullish() {
                V::U
            } else {
                resolve.invoke(h, options, &[selector])?
            };
            if list.is_nullish() {
                return Err(h.error(&format!(
                    "buff '{}' cannot resolve attribute selector '{}'",
                    h.string(id),
                    h.string(read::kind(h, selector)?)
                )));
            }
            for j in 0..h.collection_len(list) {
                if h.array_has(list, j) {
                    append(h.array_get(list, j))?;
                }
            }
        }
    }
    Ok(h.array(result))
}

fn registry(h: &Heap, owner: V) -> AttributeSet<'_> {
    let container = h.fixed(owner, buff::OWNER);
    AttributeSet::new(h, h.fixed(container, container::ATTRIBUTES))
}

pub(super) fn remove_attribute_modifiers(h: &Heap, owner: V) -> R {
    let attributes = registry(h, owner);
    attributes.batch(|| {
        let state = read::attributes(h, h.fixed(owner, buff::STATE))?;
        attributes.remove_all(read::modifiers(h, state)?)?;
        Ok(V::U)
    })
}

pub(super) fn replace_attribute_modifiers(h: &Heap, owner: V, replacements: V) -> R {
    let state = h.fixed(owner, buff::STATE);
    let previous = read::modifiers(h, read::attributes(h, state)?)?;
    let attributes = registry(h, owner);
    attributes.batch(|| {
        let current = read::attributes(h, state)?;
        if read::enabled(h, read::lifecycle(h, state)?)? == V::T {
            attributes::register_replacements(
                (0..h.collection_len(replacements)).map(|i| h.array_get(replacements, i)),
                |item| {
                    attributes
                        .update(item, add_combat_attribute_modifier)
                        .map(drop)
                },
                |item| {
                    attributes
                        .update(item, remove_combat_attribute_modifier)
                        .map(drop)
                },
            )?;
            attributes.remove_all(read::modifiers(h, current)?)?;
        }
        write::modifiers(h, current, replacements)?;
        Ok(())
    })?;
    let options = h.fixed(h.fixed(owner, buff::OWNER), container::OPTIONS);
    let refreshed = call::on_buff_attribute_modifiers_refreshed(h, options)?;
    if !refreshed.is_nullish() {
        refreshed.invoke(h, options, &[owner, previous])?;
    }
    Ok(V::U)
}

pub(super) fn refresh_attribute_modifier_values(h: &Heap, owner: V) -> R {
    replace_attribute_modifiers(h, owner, create_attribute_modifiers(h, owner)?)
}
