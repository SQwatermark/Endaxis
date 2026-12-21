//! 八槽属性结算、批量更新和 Buff 修正替换。

pub(crate) trait ChangeObserver {
    type Item: Copy;
    type Error;
    fn batching(&self) -> bool;
    fn set_batching(&self, active: bool);
    fn observers(&self) -> Vec<(Self::Item, Self::Item)>;
    fn before(&self, key: Self::Item) -> Result<Self::Item, Self::Error>;
    fn after(&self, key: Self::Item, previous: Self::Item) -> Result<(), Self::Error>;

    /// 只有最外层保存旧值。即使更新失败，也先退出批处理再通知，允许回调重新修改属性。
    fn batch<T>(&self, update: impl FnOnce() -> Result<T, Self::Error>) -> Result<T, Self::Error> {
        if self.batching() {
            return update();
        }
        let mut previous = self.observers();
        for (key, value) in &mut previous {
            *value = self.before(*key)?;
        }
        self.set_batching(true);
        let result = update();
        self.set_batching(false);
        for (key, value) in previous {
            self.after(key, value)?;
        }
        result
    }
}

/// 全部新修正登记后才能移除旧修正。失败时按登记顺序撤销本次已成功的前缀。
pub(crate) fn register_replacements<M, E>(
    replacements: impl Iterator<Item = M> + Clone,
    mut register: impl FnMut(M) -> Result<(), E>,
    mut unregister: impl FnMut(M) -> Result<(), E>,
) -> Result<(), E> {
    for (index, modifier) in replacements.clone().enumerate() {
        if let Err(error) = register(modifier) {
            for added in replacements.take(index) {
                unregister(added)?;
            }
            return Err(error);
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    Armed,
    Final,
}

#[derive(Default)]
pub(crate) struct Bounds {
    pub minimum: Option<f64>,
    pub maximum: Option<f64>,
    pub other_attribute_base_addition: Option<f64>,
    pub other_attribute_base_final_multiplier: Option<f64>,
    pub other_attribute_final_multiplier: Option<f64>,
}

pub(crate) struct ModifierValues {
    pub base_addition: f64,
    pub base_multiplier: f64,
    pub base_final_addition: f64,
    pub base_final_multiplier: f64,
    pub addition: f64,
    pub multiplier: f64,
    pub final_addition: f64,
    pub final_multiplier: f64,
}

impl Default for ModifierValues {
    fn default() -> Self {
        Self {
            base_addition: 0.0,
            base_multiplier: 0.0,
            base_final_addition: 0.0,
            base_final_multiplier: 1.0,
            addition: 0.0,
            multiplier: 0.0,
            final_addition: 0.0,
            final_multiplier: 1.0,
        }
    }
}

impl ModifierValues {
    pub(crate) fn accumulate(&mut self, values: Self) {
        self.base_addition += values.base_addition;
        self.base_multiplier += values.base_multiplier;
        self.base_final_addition += values.base_final_addition;
        self.base_final_multiplier *= values.base_final_multiplier;
        self.addition += values.addition;
        self.multiplier += values.multiplier;
        self.final_addition += values.final_addition;
        self.final_multiplier *= values.final_multiplier;
    }
}

#[derive(Debug, PartialEq)]
pub(crate) enum ReadError<E> {
    UndefinedAttribute,
    MissingBounds,
    Access(E),
}

impl<E> From<E> for ReadError<E> {
    fn from(error: E) -> Self {
        Self::Access(error)
    }
}

// JS 的 Math.max 传递 NaN，且 +0 大于 -0。
fn maximum(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a > b || (a == b && a.is_sign_positive()) {
        a
    } else {
        b
    }
}

impl Bounds {
    fn clamp(&self, value: f64) -> f64 {
        let value = maximum(value, self.minimum.unwrap_or(f64::NEG_INFINITY));
        -maximum(-value, -self.maximum.unwrap_or(f64::INFINITY))
    }
}

/// 原值存在才查询定义和已注册修正。逐项检查来源，通过后再读取八槽值。
pub(crate) fn read<E, I, F>(
    raw_value: Option<f64>,
    stage: Stage,
    filter: i32,
    additional: impl ExactSizeIterator<Item = Result<ModifierValues, E>>,
    lookup: impl FnOnce() -> Result<(Option<Bounds>, I), E>,
) -> Result<f64, ReadError<E>>
where
    I: Iterator<Item = Result<(i32, F), E>>,
    F: FnOnce() -> Result<ModifierValues, E>,
{
    let Some(raw_value) = raw_value else {
        return if additional.len() > 0 {
            Err(ReadError::UndefinedAttribute)
        } else {
            Ok(0.0)
        };
    };
    let (definition, modifiers) = lookup()?;
    if definition.is_none() && additional.len() > 0 {
        return Err(ReadError::MissingBounds);
    }

    let mut sum = ModifierValues::default();
    for modifier in modifiers {
        let (source, read_values) = modifier?;
        if source & filter == 0 {
            continue;
        }
        if definition.is_none() {
            return Err(ReadError::MissingBounds);
        }
        sum.accumulate(read_values()?);
    }
    let Some(definition) = definition else {
        return Ok(raw_value);
    };
    for values in additional {
        sum.accumulate(values?);
    }

    let base = definition.clamp(
        raw_value + sum.base_addition + definition.other_attribute_base_addition.unwrap_or(0.0),
    );
    let armed = definition.clamp(
        (base * maximum(0.0, 1.0 + sum.base_multiplier) + sum.base_final_addition)
            * sum.base_final_multiplier
            * definition
                .other_attribute_base_final_multiplier
                .unwrap_or(1.0),
    );
    if stage == Stage::Armed {
        return Ok(armed);
    }
    let final_value = ((armed + sum.addition) * maximum(0.0, 1.0 + sum.multiplier)
        + sum.final_addition)
        * sum.final_multiplier
        * definition.other_attribute_final_multiplier.unwrap_or(1.0);
    Ok(definition.clamp(final_value))
}
