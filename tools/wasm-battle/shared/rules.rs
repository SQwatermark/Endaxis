//! 两套内核共用的战斗规则。输入是数值、枚举和迭代器，不依赖任一内核的对象表示。

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Compare {
    Equal,
    NotEqual,
    Greater,
    GreaterOrEqual,
    Less,
    LessOrEqual,
}

// double 模式的容差也是单精度常量，只有操作数和中间结果使用双精度。
const TOLERANCE: f32 = 1e-5;
pub fn compare(lhs: f64, op: Compare, rhs: f64) -> bool {
    compare_typed(lhs as f32, op, rhs as f32, TOLERANCE)
}
pub fn compare_double(lhs: f64, op: Compare, rhs: f64) -> bool {
    compare_typed(lhs, op, rhs, TOLERANCE as f64)
}
fn compare_typed<T: Copy + PartialOrd + std::ops::Add<Output = T> + std::ops::Sub<Output = T>>(
    l: T,
    op: Compare,
    r: T,
    e: T,
) -> bool {
    let difference = if l >= r { l - r } else { r - l };
    match op {
        Compare::Less => l < r - e,
        Compare::LessOrEqual => l <= r + e,
        Compare::Greater => l > r + e,
        Compare::GreaterOrEqual => l >= r - e,
        Compare::Equal => difference <= e,
        Compare::NotEqual => difference > e,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Match {
    HasAny,
    HasAll,
    ExceptAny,
    ExceptAll,
}

pub fn matches<T>(
    mut tags: impl Iterator<Item = T>,
    mode: Match,
    has: impl FnMut(T) -> bool,
) -> bool {
    match mode {
        Match::HasAny => tags.any(has),
        Match::HasAll => tags.all(has),
        Match::ExceptAny => !tags.any(has),
        Match::ExceptAll => !tags.all(has),
    }
}

pub fn bezier(a: f64, b: f64, c: f64, d: f64, t: f64) -> f64 {
    let u = 1. - t;
    u * u * u * a + 3. * u * u * t * b + 3. * u * t * t * c + t * t * t * d
}

// 与 timeScaleCurve.ts 保持相同的二分次数和运算次序。
pub fn bezier_parameter(x0: f64, x1: f64, x2: f64, x3: f64, time: f64) -> f64 {
    let mut low = 0.;
    let mut high = 1.;
    for _ in 0..32 {
        let mid = (low + high) * 0.5;
        if bezier(x0, x1, x2, x3, mid) < time {
            low = mid
        } else {
            high = mid
        }
    }
    (low + high) * 0.5
}
