//! 黑板动作先读取两个操作数及其来源，再写值、写计算明细、刷新当前 Buff。
use super::super::values_ports::combine_skill_setting_factors;
use super::*;
use crate::step_bridge::programs::{Arithmetic, Column, Enhancement};
use std::rc::Rc;

struct Board<'a> {
    h: &'a Heap,
    object: V,
    direct: bool,
}

impl<'a> Board<'a> {
    fn new(h: &'a Heap, context: V) -> Result<Self, V> {
        let object = read::blackboard(h, context)?;
        Ok(Self {
            h,
            object,
            direct: h.known_instance(object, board::LAYOUT),
        })
    }
    fn value(&self, input: V) -> R {
        resolve_action_value_operand(self.h, input, self.object)
    }
    fn read(&self, input: ValueOperand) -> R {
        if self.direct {
            resolved(self.h, input, |key| get_number(self.h, self.object, key))
        } else {
            read_operand(self.h, input, self.object)
        }
    }
    fn factor(&self, key: V) -> R {
        if key == V::U {
            return Ok(V::U);
        }
        if self.direct {
            get_arts_intensity_factor(self.h, self.object, key)
        } else {
            call::get_arts_intensity_factor(self.h, self.object)?.invoke(
                self.h,
                self.object,
                &[key],
            )
        }
    }
    fn detail(&self, key: V) -> R {
        if key == V::U {
            return Ok(V::U);
        }
        if self.direct {
            get_value_calculation(self.h, self.object, key)
        } else {
            call::get_value_calculation(self.h, self.object)?.invoke(self.h, self.object, &[key])
        }
    }
    fn assign(&self, key: V, value: V) -> R {
        if self.direct {
            assign_dynamic(self.h, self.object, key, value)
        } else {
            call::assign_dynamic(self.h, self.object)?.invoke(self.h, self.object, &[key, value])
        }
    }
    fn set_factor(&self, key: V, value: V) -> R {
        if self.direct {
            set_arts_intensity_factor(self.h, self.object, key, value)
        } else {
            call::set_arts_intensity_factor(self.h, self.object)?.invoke(
                self.h,
                self.object,
                &[key, value],
            )
        }
    }
    // 本次新建的根记录没有外部持有者。只剪裁子树，保留四层说明。
    // 来自其他键的记录仍需复制，外部黑板自行管理它收到的对象。
    fn set_detail(&self, key: V, value: V, owned: bool) -> R {
        if self.direct && owned {
            let h = self.h;
            let layer = dynamic_blackboard_target(h, h.fixed(self.object, board::STATE), key)?;
            h.table_call(Detail::Calculation.ensure(h, layer)?, "set", &[key, value])?;
            Ok(V::U)
        } else if self.direct {
            set_value_calculation(self.h, self.object, key, value)
        } else {
            call::set_value_calculation(self.h, self.object)?.invoke(
                self.h,
                self.object,
                &[key, value],
            )
        }
    }
}

fn refresh(h: &Heap, context: V) -> R {
    let refresh = call::refresh_current_buff_attribute_modifiers(h, context)?;
    if !refresh.is_nullish() {
        refresh.invoke(h, context, &[])?;
    }
    Ok(V::T)
}

pub(crate) fn update(h: &Heap, step: V, context: V, kind: Calculation) -> R {
    if context == V::U {
        let name = if kind == Calculation::Update {
            "modifyActionValue"
        } else {
            "calculateActionValue"
        };
        return Err(h.error(&format!("{name} requires a combat operation context")));
    }
    let board = Board::new(h, context)?;
    let input = h.action_programs.arithmetic.resolve(step, || {
        let p = read::parameters(h, step)?;
        let key = read::key(h, p)?;
        let op = read::operation(h, p)?;
        let (left, right) = if kind == Calculation::Update {
            (None, read::value(h, p)?)
        } else {
            (
                Some(number_input(h, read::left(h, p)?)?),
                read::right(h, p)?,
            )
        };
        Ok(Arithmetic {
            key,
            op,
            operation: operation(op),
            left,
            right: number_input(h, right)?,
        })
    })?;
    let key = input.key;
    let op = input.op;
    let rounded = |value| -> R { Ok(V::num(h.num(board.read(value)?) as f32 as f64)) };
    // modifyActionValue 必须先读右侧，再读取旧值，保留观察者的访问顺序。
    let (left, right, left_key) = if let Some(left) = input.left {
        (rounded(left)?, rounded(input.right)?, left.key())
    } else {
        let right = rounded(input.right)?;
        let old = board_number(h, board.object, key)?;
        let left = if old.is_nullish() {
            0.0
        } else {
            h.num(old) as f32 as f64
        };
        (V::num(left), right, key)
    };
    let right_key = input.right.key();
    let left_detail = board.detail(left_key)?;
    let right_detail = board.detail(right_key)?;
    let factor = combine_skill_setting_factors(
        h,
        &[
            op,
            board.factor(left_key)?,
            board.factor(right_key)?,
            left,
            right,
        ],
    )?;
    let value = input
        .operation
        .and_then(|op| values::calculate(kind, op, h.num(left), h.num(right)))
        .map_or(V::U, V::num);
    board.assign(key, value)?;
    board.set_factor(key, factor)?;
    let copied = kind == Calculation::Update && op == k::ASSIGN;
    let calculation = if copied {
        right_detail
    } else {
        // assignDynamic 可能保留阈值内的旧值，明细必须读取写入后的实际值。
        let item = h.record(
            definitions::CALCULATION,
            &[op, left, right, board_number(h, board.object, key)?],
        );
        for (field, value) in [
            (k::LEFT_KEY, left_key),
            (k::RIGHT_KEY, right_key),
            (k::LEFT_CALCULATION, left_detail),
            (k::RIGHT_CALCULATION, right_detail),
        ] {
            if value != V::U {
                let value = if board.direct
                    && matches!(field, k::LEFT_CALCULATION | k::RIGHT_CALCULATION)
                {
                    limit_value_calculation(h, value, V::num(3.0))?
                } else {
                    value
                };
                h.define(item, field, value);
            }
        }
        item
    };
    board.set_detail(key, calculation, !copied)?;
    refresh(h, context)
}

pub(crate) fn store_damage(h: &Heap, step: V, context: V) -> R {
    if context == V::U {
        return Err(h.error("storeEventDamageValue requires an action context"));
    }
    let event = read::event(h, context)?;
    let mut amount = V::num(0.0);
    if h.truth(event)
        && matches!(
            read::event(h, event)?,
            k::TAKE_DAMAGE | k::TAKE_CRITICAL_DAMAGE | k::OUTPUT_DAMAGE | k::OUTPUT_CRITICAL_DAMAGE
        )
    {
        let result = read::result(h, read::payload(h, event)?)?;
        if result != V::U {
            amount = read::value(h, result)?;
        }
    }
    let p = read::parameters(h, step)?;
    if read::value(h, p)? == k::OVERFLOW {
        amount = V::num(0.0);
    }
    Board::new(h, context)?.assign(read::output_key(h, p)?, amount)?;
    Ok(V::T)
}

pub(crate) fn store_property(h: &Heap, executor: V, step: V, context: V) -> R {
    let kind = read::kind(h, step)?;
    if !h.truth(context) {
        return Err(h.error(&format!(
            "{} requires a combat operation context",
            h.string(kind)
        )));
    }
    let deps = h.fixed(executor, executor::DEPENDENCIES);
    let p = read::parameters(h, step)?;
    let source = kind == k::STORE_SOURCE_ATTRIBUTE_VALUE;
    let first = |query| executor::first_entity_id(h, executor, &[query, context]);
    let value = if source {
        let reader = read::read_source_attribute(h, deps)?;
        if !h.truth(reader) {
            return Err(h.error("storeSourceAttributeValue requires a source attribute reader"));
        }
        let target = read::target(h, p)?;
        let id = if target == V::U {
            let buff = read::buff_source_id(h, context)?;
            if buff.is_nullish() {
                read::caster_id(h, deps)?
            } else {
                buff
            }
        } else {
            first(target)?
        };
        if id == V::U {
            return Ok(V::F);
        }
        h.call(reader, V::U, &[id, p])?
    } else {
        let properties = read::entity_properties(h, deps)?;
        if !h.truth(properties) {
            return Err(h.error("storeEntityPropertyValue requires an entity property reader"));
        }
        let target = read::target(h, p)?;
        let id = if target == k::ACTION_OWNER {
            let owner = read::action_owner_id(h, context)?;
            if owner.is_nullish() {
                read::buff_owner_id(h, context)?
            } else {
                owner
            }
        } else {
            first(target)?
        };
        if id == V::U {
            if target == k::ACTION_OWNER {
                return Err(h.error(
                    "storeEntityPropertyValue actionOwner target requires an action owner",
                ));
            }
            return Ok(V::F);
        }
        call::read(h, properties)?.invoke(h, properties, &[id, read::property(h, p)?])?
    };
    let board = Board::new(h, context)?;
    let eval = |operand| -> Result<f64, V> { Ok(h.num(board.value(operand)?)) };
    let divisor = if h.truth(read::use_floor(h, p)?) {
        Some(eval(read::divisor(h, p)?)?)
    } else {
        None
    };
    let result = values::property_value(
        h.num(value),
        divisor,
        eval(read::base(h, p)?)?,
        eval(read::multiplier(h, p)?)?,
        source,
    );
    board.assign(read::target_key(h, p)?, V::num(result))?;
    refresh(h, context)
}

pub(crate) fn read_setting(h: &Heap, executor: V, step: V, context: V) -> R {
    if context == V::U {
        return Err(h.error("readSkillSettingData requires a combat operation context"));
    }
    let columns = h.action_programs.columns.resolve(step, || {
        let items = read::items(h, read::parameters(h, step)?)?;
        let mut result = Vec::with_capacity(h.collection_len(items));
        let mut cursor = h.local_iter(items)?;
        while let Some(item) = h.local_next(&mut cursor)? {
            let index = number_input(h, read::column(h, item)?)?;
            let row = read::values(h, item)?;
            let enhance = read::enhance(h, item)?;
            let enhancement = if enhance == V::U {
                None
            } else {
                let formula = read::formula(h, enhance)?;
                let a = h.num(read::param_a(h, formula)?);
                let b = if read::kind(h, formula)? == k::LINEAR {
                    None
                } else {
                    Some(h.num(read::param_b(h, formula)?))
                };
                let unit = (0..h.collection_len(row))
                    .all(|i| !h.array_has(row, i) || h.array_get(row, i) == V::num(1.0));
                Some(Enhancement {
                    target: read::target(h, enhance)?,
                    a,
                    b,
                    unit,
                })
            };
            result.push(Column {
                index,
                row,
                key: read::store_key(h, item)?,
                enhancement,
            });
        }
        Ok(Rc::from(result))
    })?;
    for item in columns.iter() {
        let board = Board::new(h, context)?;
        let column = values::round_to_even(h.num(board.read(item.index)?)) - 1.0;
        let row = item.row;
        if column < 0.0 || column >= h.collection_len(row) as f64 {
            continue;
        }
        let base = if column.is_nan() {
            V::U
        } else {
            h.array_get(row, column as usize)
        };
        let mut intensity = V::U;
        let mut factor = V::num(1.0);
        let mut value = base;
        if let Some(enhance) = &item.enhancement {
            let deps = h.fixed(executor, executor::DEPENDENCIES);
            let reader = read::read_source_attribute(h, deps)?;
            if !h.truth(reader) {
                return Err(
                    h.error("enhanced readSkillSettingData requires a source attribute reader")
                );
            }
            let target = enhance.target;
            let id = executor::character_id(h, executor, &[target, context])?;
            if id == V::U {
                return Err(h.error(&format!(
                    "readSkillSettingData target '{}' requires a Buff context",
                    h.string(target)
                )));
            }
            let attribute = h.record(
                definitions::ATTRIBUTE,
                &[k::SPECIFIC, k::PHYSICAL_AND_SPELL_INFLICTION_ENHANCE],
            );
            let request = h.record(definitions::REQUEST, &[attribute, k::FINAL_NON_CONVERTED]);
            intensity = h.call(reader, deps, &[id, request])?;
            factor = V::num(values::skill_factor(h.num(intensity), enhance.a, enhance.b));
            value = V::num(h.num(base) * h.num(factor));
        }
        let key = item.key;
        board.assign(key, value)?;
        let detail = h.record(definitions::INTENSITY, &[factor, intensity, base]);
        if let Some(enhance) = &item.enhancement {
            h.define(detail, k::UNIT_ENHANCEMENT_FACTOR, V::bool(enhance.unit));
        }
        board.set_factor(key, detail)?;
        let calculation = h.record(
            definitions::CALCULATION,
            &[k::MULTIPLY, base, factor, value],
        );
        h.define(calculation, k::SOURCE_KIND, k::SKILL_SETTING);
        h.define(calculation, k::SOURCE_COLUMN, V::num(column + 1.0));
        board.set_detail(key, calculation, true)?;
        refresh(h, context)?;
    }
    Ok(V::T)
}
