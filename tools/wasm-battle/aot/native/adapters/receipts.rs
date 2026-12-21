//! 只有追加端可以改变尾段。保存点和上一次发布只引用已经封存的段。
use super::{receipts_ports as port, *};
use crate::battle::receipts::{self as log, Segment, Store};
use port::{
    combat_receipt_collector as sink, combat_receipt_history as stream,
    combat_receipt_view as view, hit_identity_index as hits, keys as k, read,
};

impl Store<V> for Heap {
    fn with_segment<T>(&self, id: V, visit: impl FnOnce(&Segment<V>) -> T) -> T {
        self.read(id, |data| {
            let Data::ReceiptSegment(segment) = data else {
                unreachable!("sealed receipt segment")
            };
            visit(segment)
        })
    }
}

fn shallow(h: &Heap, value: V) -> R {
    if let Some((layout, fields)) = h.copy_record(value, Some) {
        return Ok(h.alloc_data(Data::Record(layout, fields), true));
    }
    Ok(h.from_fields(h.entries(value)?, true))
}

// 引用和 data 的字段都是标量。只有伤害计算详情持有嵌套数组与对象。
fn detail(h: &Heap, value: V) -> R {
    if !value.is_ref() {
        return Ok(value);
    }
    if h.collection_name(value) == "Array" {
        let mut items = h.array_values(value);
        for item in &mut items {
            *item = detail(h, *item)?;
        }
        return Ok(h.freeze(h.array(items)));
    }
    if let Some((layout, mut fields)) = h.copy_record(value, Some) {
        for child in fields.iter_mut().filter(|v| v.is_ref()) {
            *child = detail(h, *child)?;
        }
        return Ok(h.alloc_data(Data::Record(layout, fields), true));
    }
    let mut fields = h.entries(value)?;
    for (_, child) in &mut fields {
        *child = detail(h, *child)?;
    }
    Ok(h.from_fields(fields, true))
}

fn copy_entry(h: &Heap, entry: V, sequence: usize, ownership: V) -> R {
    let sequence = V::num(sequence as f64);
    let snapshot = |key: V, value: &mut V| -> Result<(), V> {
        match key {
            k::SEQUENCE => *value = sequence,
            _ if !value.is_ref() => {}
            k::DATA if ownership == k::TAKE => {
                h.freeze(*value);
            }
            k::SUBJECT | k::PRODUCED_BY | k::RUNTIME_SOURCE | k::DATA => {
                *value = shallow(h, *value)?;
            }
            k::DAMAGE_TAGS => *value = h.freeze(h.array(h.array_values(*value))),
            k::BUFF_DAMAGE_EFFECTS
            | k::BUFF_ATTRIBUTE_EFFECTS
            | k::SKILL_MULTIPLIER_CALCULATION
            | k::APPLIED_DAMAGE_MODIFIERS => {
                *value = detail(h, *value)?;
            }
            _ => {}
        }
        Ok(())
    };
    if let Some((layout, mut fields)) = h.copy_record(entry, super::receipt_layout) {
        for (&key, value) in super::LAYOUTS[layout as usize]
            .iter()
            .zip(fields.iter_mut())
        {
            snapshot(key, value)?;
        }
        return Ok(h.alloc_data(Data::Record(layout, fields), true));
    }
    let mut fields = h.entries(entry)?;
    let mut has_sequence = false;
    for (key, value) in &mut fields {
        has_sequence |= *key == k::SEQUENCE;
        snapshot(*key, value)?;
    }
    if !has_sequence {
        fields.push((k::SEQUENCE, sequence));
    }
    Ok(h.from_fields(fields, true))
}

pub(super) fn history(h: &Heap, owner: V, saved: V) -> R {
    let saved = if saved == V::U {
        view::new(h, &[])?
    } else {
        saved
    };
    if !h.known_instance(saved, view::LAYOUT) {
        return Err(h.error("receipt history requires an owned snapshot"));
    }
    let root = head(h, saved);
    h.write_fixed(owner, stream::HEAD, root.unwrap_or(V::NULL));
    h.write_fixed(owner, stream::COUNT, V::num(log::len(h, root) as f64));
    h.write_fixed(owner, stream::TAIL, h.array(Vec::new()));
    h.write_fixed(owner, stream::VIEW, saved);
    h.write_fixed(owner, stream::IDENTITY, h.object(&[]));
    h.write_fixed(owner, stream::CURSORS, h.collection_new("WeakMap", &[])?);
    Ok(V::U)
}

pub(super) fn append(h: &Heap, owner: V, entry: V, ownership: V) -> R {
    let count = h.fixed(owner, stream::COUNT).number() as usize;
    let receipt = copy_entry(h, entry, count, ownership)?;
    append_frozen(h, owner, count, receipt)
}

// 队伍资源的 data 在回执产生时新建，不含来源引用。
pub(super) fn record_team(
    h: &Heap,
    collector: V,
    frame: V,
    time: V,
    event: V,
    data: V,
) -> Result<bool, V> {
    if !h.known_instance(collector, sink::LAYOUT) {
        return Ok(false);
    }
    let owner = h.fixed(collector, sink::HISTORY);
    let count = h.fixed(owner, stream::COUNT).number() as usize;
    let entry = port::rows::team(h, frame, time, event, h.freeze(data), V::num(count as f64));
    append_frozen(h, owner, count, h.freeze(entry))?;
    Ok(true)
}

// SkillRuntime.record 的输入不带 subject，且 data 在调用点独占。
// 保留来源对象的快照语义，只有需要旁路通知的事件才走通用入口。
pub(super) struct SkillEvent {
    pub frame: V,
    pub time: V,
    pub event: V,
    pub source: V,
    pub data: V,
    pub produced: V,
    pub target: V,
}

pub(super) fn record_skill(h: &Heap, collector: V, entry: &SkillEvent) -> Result<bool, V> {
    use super::receipts_ports::rows;
    if !h.known_instance(collector, sink::LAYOUT)
        || (entry.event == k::CHARACTER_PASSIVE_UI_VALUE_CHANGED && entry.target != V::U)
    {
        return Ok(false);
    }
    let owner = h.fixed(collector, sink::HISTORY);
    let count = h.fixed(owner, stream::COUNT).number() as usize;
    let next = V::num(count as f64);
    let &SkillEvent {
        frame,
        time,
        event,
        source,
        data,
        produced,
        target,
    } = entry;
    let produced = if produced.is_ref() {
        shallow(h, produced)?
    } else {
        produced
    };
    h.freeze(data);
    let row = match (produced, target) {
        (V::U, V::U) => rows::skill(h, frame, time, event, source, data, next),
        (V::U, t) => rows::targeted(h, frame, time, event, source, t, data, next),
        (p, V::U) => rows::produced(h, frame, time, event, source, p, data, next),
        (p, t) => rows::targeted_produced(h, frame, time, event, source, p, t, data, next),
    };
    append_frozen(h, owner, count, h.freeze(row))?;
    Ok(true)
}

fn append_frozen(h: &Heap, owner: V, count: usize, receipt: V) -> R {
    let size = h.write(h.fixed(owner, stream::TAIL), |d| {
        let Data::Collection(Collection::Array(tail)) = d else {
            unreachable!("receipt tail")
        };
        tail.push(receipt);
        tail.len()
    });
    h.write_fixed(owner, stream::COUNT, V::num((count + 1) as f64));
    h.write_fixed(owner, stream::VIEW, V::U);
    if size >= log::SEGMENT_SIZE {
        seal(h, owner)?;
    }
    Ok(V::U)
}

pub(super) fn seal(h: &Heap, owner: V) -> R {
    let entries = h.write(h.fixed(owner, stream::TAIL), |d| {
        let Data::Collection(Collection::Array(tail)) = d else {
            unreachable!("receipt tail")
        };
        std::mem::take(tail)
    });
    if !entries.is_empty() {
        let previous = h.fixed(owner, stream::HEAD);
        let segment = Segment {
            previous: previous.is_ref().then_some(previous),
            start: h.fixed(owner, stream::COUNT).number() as usize - entries.len(),
            entries: entries.into_boxed_slice(),
        };
        h.write_fixed(owner, stream::HEAD, h.alloc(Data::ReceiptSegment(segment)));
    }
    Ok(V::U)
}

pub(super) fn snapshot(h: &Heap, owner: V) -> R {
    let cached = h.fixed(owner, stream::VIEW);
    if cached != V::U {
        return Ok(cached);
    }
    seal(h, owner)?;
    let saved = view_of(
        h,
        h.fixed(owner, stream::HEAD),
        h.fixed(owner, stream::COUNT),
    )?;
    h.write_fixed(owner, stream::VIEW, saved);
    Ok(saved)
}

pub(super) fn view(h: &Heap, owner: V) -> R {
    h.write_fixed(owner, view::SEGMENTS, V::NULL);
    h.write_fixed(owner, view::ARRAY, V::U);
    h.freeze(owner);
    Ok(V::U)
}

pub(super) fn view_of(h: &Heap, node: V, count: V) -> R {
    let saved = view::new(h, &[])?;
    h.write_fixed(saved, view::SEGMENTS, node);
    debug_assert_eq!(length(h, saved)?, count);
    Ok(saved)
}

pub(super) fn head(h: &Heap, owner: V) -> Option<V> {
    let node = h.fixed(owner, view::SEGMENTS);
    node.is_ref().then_some(node)
}

pub(super) fn length(h: &Heap, owner: V) -> R {
    Ok(V::num(log::len(h, head(h, owner)) as f64))
}

fn index(value: V, upper: usize) -> Option<usize> {
    if !value.is_num() {
        return None;
    }
    let number = value.number();
    (number >= 0. && number <= upper as f64 && number.fract() == 0.).then_some(number as usize)
}

pub(super) fn entries(h: &Heap, owner: V, from: V, to: V) -> R {
    let root = head(h, owner);
    let size = log::len(h, root);
    let start = if from == V::U {
        Some(0)
    } else {
        index(from, size)
    };
    let end = if to == V::U {
        Some(size)
    } else {
        index(to, size)
    };
    if let (Some(start), Some(end)) = (start, end) {
        if start <= end {
            return Ok(h.array(log::range(h, root, start, end)));
        }
    }
    Err(h.error("receipt range must be within this history"))
}

pub(super) fn array(h: &Heap, owner: V) -> R {
    let cached = h.fixed(owner, view::ARRAY);
    if cached != V::U {
        return Ok(cached);
    }
    let value = h.freeze(entries(h, owner, V::U, V::U)?);
    h.write_fixed(owner, view::ARRAY, value);
    Ok(value)
}

pub(super) fn get(h: &Heap, owner: V, sequence: V) -> R {
    let root = head(h, owner);
    let Some(sequence) = index(sequence, log::len(h, root)) else {
        return Ok(V::U);
    };
    let cached = h.fixed(owner, view::ARRAY);
    if cached != V::U {
        return Ok(h.array_get(cached, sequence));
    }
    let mut current = root;
    while let Some(id) = current {
        let (previous, found) = h.with_segment(id, |s| {
            (
                s.previous,
                sequence
                    .checked_sub(s.start)
                    .and_then(|i| s.entries.get(i).copied()),
            )
        });
        if let Some(v) = found {
            return Ok(v);
        }
        current = previous;
    }
    Ok(V::U)
}

pub(super) fn collector(h: &Heap, owner: V, saved: V) -> R {
    let identities = hits::new(h, &[])?;
    h.write_fixed(owner, sink::HIT_IDENTITIES, identities);
    h.write_fixed(
        owner,
        sink::PASSIVE_UI_VALUES,
        h.collection_new("Map", &[])?,
    );
    h.write_fixed(owner, sink::HISTORY, stream::new(h, &[saved])?);
    if saved != V::U {
        let root = head(h, saved);
        for entry in log::range(h, root, 0, log::len(h, root)) {
            hits::observe_creation(h, identities, &[entry])?;
            match read::event(h, entry)? {
                k::DAMAGE_APPLIED => {
                    let data = read::data(h, entry)?;
                    if !data.is_nullish() {
                        let key = read::hit_identity(h, data)?;
                        if key.is_str() {
                            hits::restore_hit(h, identities, &[key])?;
                        }
                    }
                }
                k::CHARACTER_PASSIVE_UI_VALUE_CHANGED if read::target_id(h, entry)? != V::U => {
                    sink::record_passive_ui_value(h, owner, &[entry, k::RESTORE])?;
                }
                _ => {}
            }
        }
    }
    Ok(V::U)
}

pub(super) fn record(h: &Heap, owner: V, entry: V, ownership: V) -> R {
    hits::observe_creation(h, h.fixed(owner, sink::HIT_IDENTITIES), &[entry])?;
    if read::event(h, entry)? == k::CHARACTER_PASSIVE_UI_VALUE_CHANGED
        && read::target_id(h, entry)? != V::U
    {
        let mode = if ownership.is_nullish() {
            k::COPY
        } else {
            ownership
        };
        sink::record_passive_ui_value(h, owner, &[entry, mode])
    } else {
        append(h, h.fixed(owner, sink::HISTORY), entry, ownership)
    }
}
