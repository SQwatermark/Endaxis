//! 动作黑板、数值运算和条件树。条件可能执行子图，不能预先求出全部子项。
const EPSILON: f64 = 0.00001;

pub trait Blackboard {
    type Id: Copy;
    type Error;
    fn direct(&self, layer: Self::Id, key: Self::Id) -> Result<Option<Self::Id>, Self::Error>;
    fn entity(&self, layer: Self::Id) -> Result<Option<Self::Id>, Self::Error>;
    fn number(&self, value: Self::Id) -> Option<f64>;
    fn write(&self, layer: Self::Id, key: Self::Id, value: Self::Id) -> Result<(), Self::Error>;
}

/// 只回退一次，实体层的上级不参与读取。
pub fn read<B: Blackboard>(b: &B, layer: B::Id, key: B::Id) -> Result<Option<B::Id>, B::Error> {
    if let Some(value) = b.direct(layer, key)? {
        return Ok(Some(value));
    }
    match b.entity(layer)? {
        Some(entity) => b.direct(entity, key),
        None => Ok(None),
    }
}

pub fn dynamic_target<B: Blackboard>(b: &B, layer: B::Id, key: &str) -> Result<B::Id, B::Error> {
    if key.starts_with("EntityBB_") {
        return Ok(b.entity(layer)?.unwrap_or(layer));
    }
    Ok(layer)
}

/// 近似相同的赋值不触发写入，也保留原有倍率与计算说明。
pub fn assign<B: Blackboard>(
    b: &B,
    target: B::Id,
    key: B::Id,
    value: B::Id,
) -> Result<bool, B::Error> {
    let old = b.direct(target, key)?.and_then(|v| b.number(v));
    if matches!((old, b.number(value)), (Some(a), Some(b)) if (a-b).abs() <= EPSILON) {
        return Ok(false);
    }
    b.write(target, key, value)?;
    Ok(true)
}

#[derive(Clone, Copy)]
pub enum Operand<Key> {
    Constant(f64),
    Parameter(Key),
    Variable(Key),
}

impl<K: Copy> Operand<K> {
    /// 宏形参在进入动作前应已替换。变量只有在实际读取失败后才访问缺省值。
    pub fn resolve<E>(
        self,
        read: impl FnOnce(K) -> Result<Option<f64>, E>,
        fallback: impl FnOnce(K) -> Result<f64, E>,
        unbound: impl FnOnce(K) -> E,
    ) -> Result<f64, E> {
        match self {
            Self::Constant(value) => Ok(value),
            Self::Parameter(id) => Err(unbound(id)),
            Self::Variable(key) => match read(key)? {
                Some(value) => Ok(value),
                None => fallback(key),
            },
        }
    }
}

#[derive(Copy, Clone)]
pub enum Operation {
    Assign,
    Add,
    Multiply,
    Divide,
    Floor,
    Ceil,
    RoundToInt,
}

#[derive(Copy, Clone, PartialEq)]
pub enum Calculation {
    Update,
    Expression,
}

// 保留 Math.floor 的负零，以及偶数舍入时 -0.5 向上得到正零的行为。
pub fn round_to_even(value: f64) -> f64 {
    let lower = value.floor();
    let fraction = value - lower;
    if fraction < 0.5 || (fraction == 0.5 && lower % 2.0 == 0.0) {
        lower
    } else {
        lower + 1.0
    }
}

pub fn unity_int(value: f64) -> f64 {
    if !value.is_finite() || value < i32::MIN as f64 || value > i32::MAX as f64 {
        return i32::MIN as f64;
    }
    value.trunc()
}

/// 技能配置表的增强列。分母只用于非线性的增强公式。
pub fn skill_factor(intensity: f64, param_a: f64, param_b: Option<f64>) -> f64 {
    let product = param_a * intensity;
    1.0 + match param_b {
        None => product,
        Some(b) => product / (b + intensity),
    }
}

/// 属性读取写回 Unity 单精度数值，实体生命和失衡保留账本精度。
pub fn property_value(
    raw: f64,
    divisor: Option<f64>,
    base: f64,
    multiplier: f64,
    attribute: bool,
) -> f64 {
    let scaled = divisor.map_or(raw, |d| (raw / d).floor());
    let result = base + scaled * multiplier;
    if attribute {
        result as f32 as f64
    } else {
        result
    }
}

pub fn calculate(kind: Calculation, op: Operation, left: f64, right: f64) -> Option<f64> {
    use Operation::*;
    // calculateActionValue 的除法直接按浮点规则执行，原值更新才有近零除数保护。
    let value = match op {
        Add => (left + right) as f32 as f64,
        Multiply => (left * right) as f32 as f64,
        Divide if kind == Calculation::Update && right.abs() <= EPSILON => 0.0,
        Divide => (left / right) as f32 as f64,
        _ if kind == Calculation::Expression => return None,
        Assign => right,
        Floor => unity_int((right + EPSILON).floor()),
        Ceil => unity_int((right - EPSILON).ceil()),
        RoundToInt => unity_int(round_to_even(right)),
    };
    Some(value)
}

pub fn probability<E>(
    value: f64,
    sample: impl FnOnce() -> Result<f64, E>,
    invalid: impl FnOnce() -> E,
) -> Result<bool, E> {
    let probability = value as f32;
    if !(probability > EPSILON as f32) {
        return Ok(false);
    }
    let draw = sample()?;
    if !(0.0..=1.0).contains(&draw) {
        return Err(invalid());
    }
    Ok(probability + EPSILON as f32 >= draw as f32)
}

#[derive(Clone, Copy)]
pub enum Condition<Id> {
    Predicate(Id),
    Action,
    Not(Id),
    Group {
        all: bool,
        children: Id,
        count: usize,
    },
}

pub trait Conditions {
    type Id: Copy;
    type Error;
    fn condition(&self, input: Self::Id) -> Result<Condition<Self::Id>, Self::Error>;
    fn child(&self, children: Self::Id, index: usize) -> Option<Self::Id>;
}

/// 缓存只记录定义中是否有动作依赖。动作返回值和黑板数值每次重新计算。
pub trait Dependencies: Conditions {
    fn cached(&self, input: Self::Id) -> Option<bool>;
    fn save(&self, input: Self::Id, value: bool) -> Result<(), Self::Error>;
}

pub fn invokes_action<H: Dependencies>(host: &H, input: H::Id) -> Result<bool, H::Error> {
    if let Some(answer) = host.cached(input) {
        return Ok(answer);
    }
    let answer = match host.condition(input)? {
        Condition::Action => true,
        Condition::Predicate(_) => false,
        Condition::Not(child) => invokes_action(host, child)?,
        Condition::Group {
            children, count, ..
        } => {
            let mut found = false;
            for index in 0..count {
                if let Some(child) = host.child(children, index) {
                    if invokes_action(host, child)? {
                        found = true;
                        break;
                    }
                }
            }
            found
        }
    };
    host.save(input, answer)?;
    Ok(answer)
}

pub trait Evaluation: Conditions {
    type Path: Copy;
    fn nested(&self, path: Self::Path, index: Option<usize>) -> Self::Path;
    fn predicate(&self, id: Self::Id) -> Result<bool, Self::Error>;
    fn action(&self, input: Self::Id, path: Self::Path) -> Result<bool, Self::Error>;
    fn observe(&self, _input: Self::Id, _result: bool) -> Result<(), Self::Error> {
        Ok(())
    }
}

pub fn evaluate<H: Evaluation>(host: &H, input: H::Id, path: H::Path) -> Result<bool, H::Error> {
    let result = evaluate_input(host, input, path)?;
    host.observe(input, result)?;
    Ok(result)
}

pub fn evaluate_input<H: Evaluation>(
    host: &H,
    input: H::Id,
    path: H::Path,
) -> Result<bool, H::Error> {
    match host.condition(input)? {
        Condition::Predicate(id) => host.predicate(id),
        Condition::Action => host.action(input, path),
        Condition::Not(id) => Ok(!evaluate(host, id, host.nested(path, None))?),
        Condition::Group {
            all,
            children,
            count,
        } => {
            for index in 0..count {
                if let Some(child) = host.child(children, index) {
                    let passed = evaluate(host, child, host.nested(path, Some(index)))?;
                    if passed != all {
                        return Ok(!all);
                    }
                }
            }
            Ok(all)
        }
    }
}

pub trait Reset: Evaluation {
    type Reason: Copy;
    fn reset(
        &self,
        input: Self::Id,
        path: Self::Path,
        reason: Self::Reason,
    ) -> Result<(), Self::Error>;
}

/// 复位遍历完整条件树，包括上次因短路而跳过的动作。
pub fn reset<H: Reset>(
    host: &H,
    input: H::Id,
    path: H::Path,
    reason: H::Reason,
) -> Result<(), H::Error> {
    match host.condition(input)? {
        Condition::Predicate(_) => (),
        Condition::Action => host.reset(input, path, reason)?,
        Condition::Not(child) => reset(host, child, host.nested(path, None), reason)?,
        Condition::Group {
            children, count, ..
        } => {
            for index in 0..count {
                if let Some(child) = host.child(children, index) {
                    reset(host, child, host.nested(path, Some(index)), reason)?;
                }
            }
        }
    }
    Ok(())
}
