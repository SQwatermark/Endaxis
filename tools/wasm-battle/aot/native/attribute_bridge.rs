use super::battle::attributes::{self, Bounds, ModifierValues, ReadError, Stage};
use super::generated::{fields, keys};
use super::{Data, Heap, R, V};

/// 字段顺序由编译器检查。未带入 CombatAttributeSet 的纯函数内核只走通用读取。
#[derive(Clone, Copy, Default)]
pub(crate) struct Layouts {
    pub modifier: u16,
    pub values: u16,
}

impl Layouts {
    #[inline]
    pub fn slots(self, h: &Heap, record: V) -> Option<[V; 8]> {
        if self.values == 0 || !record.is_ref() {
            return None;
        }
        h.read(record, |data| match data {
            Data::Record(layout, items)
                if *layout == self.values && items.iter().all(|v| v.is_num()) =>
            {
                (&items[..]).try_into().ok()
            }
            _ => None,
        })
    }

    #[inline]
    fn modifier(self, h: &Heap, record: V) -> Option<(i32, V)> {
        if self.modifier == 0 || !record.is_ref() {
            return None;
        }
        h.read(record, |data| match data {
            Data::Record(layout, items)
                if *layout == self.modifier
                    && items[2].is_num()
                    && items[1].is_ref()
                    && (i32::MIN as f64..=i32::MAX as f64).contains(&items[2].number()) =>
            {
                Some((items[2].number() as i32, items[1]))
            }
            _ => None,
        })
    }
}

fn bounds(h: &Heap, record: V, stage: Stage) -> Result<Bounds, V> {
    let optional = |v: V| (!v.is_nullish()).then(|| h.num(v));
    Ok(Bounds {
        minimum: optional(fields::minimum(h, record)?),
        maximum: optional(fields::maximum(h, record)?),
        other_attribute_base_addition: optional(fields::other_attribute_base_addition(h, record)?),
        other_attribute_base_final_multiplier: optional(
            fields::other_attribute_base_final_multiplier(h, record)?,
        ),
        other_attribute_final_multiplier: if stage == Stage::Armed {
            None
        } else {
            optional(fields::other_attribute_final_multiplier(h, record)?)
        },
    })
}

pub(super) fn values(h: &Heap, record: V, layouts: Layouts) -> Result<ModifierValues, V> {
    if let Some(items) = layouts.slots(h, record) {
        return Ok(ModifierValues {
            addition: items[0].number(),
            multiplier: items[1].number(),
            final_addition: items[2].number(),
            final_multiplier: items[3].number(),
            base_addition: items[4].number(),
            base_multiplier: items[5].number(),
            base_final_addition: items[6].number(),
            base_final_multiplier: items[7].number(),
        });
    }
    Ok(ModifierValues {
        base_addition: h.num(fields::base_addition(h, record)?),
        base_multiplier: h.num(fields::base_multiplier(h, record)?),
        base_final_addition: h.num(fields::base_final_addition(h, record)?),
        base_final_multiplier: h.num(fields::base_final_multiplier(h, record)?),
        addition: h.num(fields::addition(h, record)?),
        multiplier: h.num(fields::multiplier(h, record)?),
        final_addition: h.num(fields::final_addition(h, record)?),
        final_multiplier: h.num(fields::final_multiplier(h, record)?),
    })
}

pub(super) fn read(h: &Heap, state: V, attribute: V, stage: V, filter: V, additional: V) -> R {
    let stage = if stage == keys::ARMED {
        Stage::Armed
    } else {
        Stage::Final
    };
    read_set(
        h,
        state,
        attribute,
        stage,
        h.int(filter),
        additional,
        Layouts::default(),
    )
}

pub(super) fn read_set(
    h: &Heap,
    state: V,
    attribute: V,
    stage: Stage,
    filter: i32,
    additional: V,
    layouts: Layouts,
) -> R {
    let len = |v: V| {
        if v.is_nullish() {
            0
        } else {
            h.collection_len(v)
        }
    };
    let additional = (0..len(additional)).map(|i| values(h, h.array_get(additional, i), layouts));
    let raw = h.map_value(fields::raw_values(h, state)?, attribute);
    attributes::read(
        (raw != V::U).then(|| h.num(raw)),
        stage,
        filter,
        additional,
        || {
            let registered = h.map_value(fields::modifiers_by_attribute(h, state)?, attribute);
            let definition = h.map_value(fields::definitions(h, state)?, attribute);
            let bounds = (definition != V::U)
                .then(|| bounds(h, definition, stage))
                .transpose()?;
            let modifiers = (0..len(registered)).map(move |i| {
                let modifier = h.array_get(registered, i);
                let (source, slots) = match layouts.modifier(h, modifier) {
                    Some((source, slots)) => (source, Some(slots)),
                    None => (h.int(fields::source(h, modifier)?), None),
                };
                Ok((source, move || {
                    let slots = match slots {
                        Some(slots) => slots,
                        None => fields::values(h, modifier)?,
                    };
                    values(h, slots, layouts)
                }))
            });
            Ok((bounds, modifiers))
        },
    )
    .map(V::num)
    .map_err(|error| match error {
        ReadError::UndefinedAttribute => h.error(&format!(
            "attribute '{}' is not defined",
            h.string(attribute)
        )),
        ReadError::MissingBounds => h.error(&format!(
            "attribute '{}' requires explicit native bounds",
            h.string(attribute)
        )),
        ReadError::Access(value) => value,
    })
}
