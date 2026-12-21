//! timeDilationRuntime.ts 的倍率、时钟和逐帧调度。
//! 当前实例和继承记录由战斗状态持有，不把帧内选出的倍率缓存到下一帧。
use super::super::rules;

const VALIDITY_EPSILON: f64 = 0.00001;
const SELECTION_EPSILON: f64 = 0.00001;

/// 时间膨胀实例与历史时钟属于切面，查询时用当前实例重新选择倍率。
#[derive(Clone, Copy)]
pub struct Clocks<Id> {
    pub inheritance: Id,
    pub globals: Id,
    pub entities: Id,
    pub ignores: Id,
    pub next_instance: f64,
    pub global_time: f64,
    pub entity_times: Id,
}

// 字段顺序与 startGlobal / startEntity 构造出的状态一致。
// 全局实例的可选配置和来源按创建时的顺序挂在同一条记录的尾部。
#[derive(Clone, Copy)]
pub struct Global<Id> {
    pub id: f64,
    pub duration_seconds: f64,
    pub elapsed_seconds: f64,
    pub slot: Id,
    pub priority: f64,
    pub current_scale: f64,
    pub active: bool,
}

#[derive(Clone, Copy)]
pub struct Entity<Id> {
    pub id: f64,
    pub entity_id: Id,
    pub duration_seconds: f64,
    pub elapsed_seconds: f64,
    pub slot: Id,
    pub priority: f64,
    pub current_scale: f64,
    pub active: bool,
    pub curve_id: f64,
    pub lifetime_uses_global_scale: bool,
}

#[derive(Clone, Copy)]
pub struct Inheritance<Id> {
    pub source_id: Id,
    pub inherited_scale: f64,
    pub source_final_scale: f64,
    pub source_ignores_global: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scope {
    Entity,
    Global,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EndReason {
    Natural,
    Replaced,
    Stopped,
}

#[derive(Clone, Copy, Debug)]
pub struct Lifetime {
    pub duration: f64,
    pub elapsed: f64,
}

impl Lifetime {
    pub fn valid(self) -> bool {
        self.duration < 0.0 || self.elapsed <= self.duration + VALIDITY_EPSILON
    }
    pub fn progress(self) -> f64 {
        if self.duration == 0.0 {
            return 0.0;
        }
        let progress = self.elapsed / self.duration;
        if progress >= 1.0 {
            1.0
        } else {
            nonnegative(progress)
        }
    }
}

pub fn nonnegative(scale: f64) -> f64 {
    if scale <= 0.0 {
        0.0
    } else {
        scale
    }
}

/// 同倍率保留先登记的实例，优先级仅用于同槽位的准入。
pub struct SelectedGlobal<T> {
    pub instance: Option<T>,
    pub scale: f64,
}

pub fn select_global<T, E>(
    instances: impl Iterator<Item = T>,
    mut read: impl FnMut(T) -> Result<f64, E>,
) -> Result<SelectedGlobal<T>, E>
where
    T: Copy,
{
    let mut instance = None;
    let mut scale = f64::MAX;
    for candidate in instances {
        let next = read(candidate)?;
        if scale - SELECTION_EPSILON <= next {
            continue;
        }
        instance = Some(candidate);
        scale = next;
    }
    Ok(SelectedGlobal {
        instance,
        scale: if instance.is_some() { scale } else { 1.0 },
    })
}

#[derive(Clone, Copy, Debug)]
pub struct Scales {
    pub global: f64,
    pub local: f64,
    pub ignores_global: bool,
}
impl Scales {
    pub fn entity(self) -> f64 {
        nonnegative(
            self.local
                * if self.ignores_global {
                    1.0
                } else {
                    self.global
                },
        )
    }
}

/// 只有来源最终倍率发生变化才覆盖发射时传入的初始倍率。继承的值取来源自身倍率。
pub fn source_scale_changed(previous: f64, current: f64) -> bool {
    let difference = (current - previous).abs();
    let tolerance = (1e-6 * previous.abs().max(current.abs())).max(1.121039e-44);
    !(difference <= tolerance)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AbilityTickDeltas {
    pub default_delta_seconds: f64,
    pub global_scaled_delta_seconds: f64,
    pub self_scaled_delta_seconds: f64,
    pub global_and_self_scaled_delta_seconds: f64,
    pub skill_cooldown_delta_seconds: f64,
}

impl AbilityTickDeltas {
    pub fn uniform(raw: f64) -> Self {
        Self {
            default_delta_seconds: raw,
            global_scaled_delta_seconds: raw,
            self_scaled_delta_seconds: raw,
            global_and_self_scaled_delta_seconds: raw,
            skill_cooldown_delta_seconds: raw,
        }
    }

    pub fn scaled(raw: f64, scales: Scales, scale_cooldown: bool) -> Self {
        let global = raw * scales.global;
        Self {
            default_delta_seconds: raw,
            global_scaled_delta_seconds: global,
            self_scaled_delta_seconds: raw * scales.entity(),
            global_and_self_scaled_delta_seconds: global * scales.local,
            skill_cooldown_delta_seconds: if scale_cooldown { global } else { raw },
        }
    }
}

/// 只取当前曲线段两端实际参与计算的一侧切线。
#[derive(Clone, Copy)]
pub struct CurvePoint {
    pub time: f64,
    pub value: f64,
    pub tangent: f64,
    pub weight: f64,
}

struct Segment {
    start: (f64, f64),
    end: (f64, f64),
    controls: Option<[f64; 4]>,
}

impl Segment {
    fn new(left: CurvePoint, right: CurvePoint) -> Self {
        let controls = (left.tangent.is_finite() && right.tangent.is_finite()).then(|| {
            let duration = right.time - left.time;
            let a = duration * left.weight;
            let b = duration * right.weight;
            [
                left.time + a,
                left.value + a * left.tangent,
                right.time - b,
                right.value - b * right.tangent,
            ]
        });
        Self {
            start: (left.time, left.value),
            end: (right.time, right.value),
            controls,
        }
    }

    fn value(&self, time: f64) -> f64 {
        let Some([x1, y1, x2, y2]) = self.controls else {
            return self.start.1;
        };
        let parameter = rules::bezier_parameter(self.start.0, x1, x2, self.end.0, time);
        rules::bezier(self.start.1, y1, y2, self.end.1, parameter)
    }
}

pub fn evaluate_segment(left: CurvePoint, right: CurvePoint, time: f64) -> f64 {
    Segment::new(left, right).value(time)
}

/// 内联曲线在程序目录中只编译一次。区间边界仍归左段，最后一个关键帧取自身值。
pub struct Curve {
    first: (f64, f64),
    segments: Vec<Segment>,
}

impl Curve {
    pub fn new(first: CurvePoint, count: usize) -> Self {
        Self {
            first: (first.time, first.value),
            segments: Vec::with_capacity(count - 1),
        }
    }

    pub fn push(&mut self, left: CurvePoint, right: CurvePoint) {
        self.segments.push(Segment::new(left, right));
    }

    pub fn evaluate(&self, time: f64) -> f64 {
        if time <= self.first.0 {
            return self.first.1;
        }
        let Some(last) = self.segments.last() else {
            return self.first.1;
        };
        if time >= last.end.0 {
            return last.end.1;
        }
        for segment in &self.segments {
            if time <= segment.end.0 {
                return segment.value(time);
            }
        }
        last.end.1
    }
}

pub trait Frame {
    type Instance: Copy;
    type Error;

    fn global_scale(&self) -> Result<f64, Self::Error>;
    fn count(&self, scope: Scope) -> usize;
    fn instance(&self, scope: Scope, index: usize) -> Self::Instance;
    /// 返回 false 表示当前实例已到期，尚未执行本帧的曲线和累加。
    fn tick_if_active(
        &self,
        scope: Scope,
        instance: Self::Instance,
        seconds: f64,
        global: f64,
    ) -> Result<bool, Self::Error>;
    fn refresh_inherited(&self) -> Result<(), Self::Error>;
    fn remove(&self, scope: Scope, index: usize) -> Self::Instance;
    fn notify_ended(
        &self,
        scope: Scope,
        instance: Self::Instance,
        reason: EndReason,
    ) -> Result<(), Self::Error>;
    fn accumulate_clocks(&self, seconds: f64, global: f64) -> Result<(), Self::Error>;
}

/// 实体寿命用帧初全局倍率。每次改变或移除实例都立即传播，累计时钟使用帧末倍率。
pub fn advance<F: Frame>(host: &F, seconds: f64) -> Result<(), F::Error> {
    let global = host.global_scale()?;
    for scope in [Scope::Entity, Scope::Global] {
        for index in (0..host.count(scope)).rev() {
            let instance = host.instance(scope, index);
            if host.tick_if_active(scope, instance, seconds, global)? {
                host.refresh_inherited()?;
            } else {
                let removed = host.remove(scope, index);
                host.refresh_inherited()?;
                host.notify_ended(scope, removed, EndReason::Natural)?;
            }
        }
    }
    host.accumulate_clocks(seconds, host.global_scale()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn near_ties_keep_the_first_global() {
        let values = [0.5, 0.499995, 0.49998, 0.499979];
        let result = select_global(0..values.len(), |i| Ok::<_, ()>(values[i])).unwrap();
        assert_eq!(result.instance, Some(2));
        assert_eq!(result.scale, 0.49998);
    }

    #[test]
    fn ignoring_global_keeps_global_and_combined_clocks_distinct() {
        let scales = Scales {
            global: 0.5,
            local: 0.25,
            ignores_global: true,
        };
        let deltas = AbilityTickDeltas::scaled(1.0, scales, true);
        assert_eq!(deltas.default_delta_seconds, 1.0);
        assert_eq!(deltas.global_scaled_delta_seconds, 0.5);
        assert_eq!(deltas.self_scaled_delta_seconds, 0.25);
        assert_eq!(deltas.global_and_self_scaled_delta_seconds, 0.125);
        assert_eq!(deltas.skill_cooldown_delta_seconds, 0.5);
        assert!(!source_scale_changed(0.25, 0.2500001));
        assert!(source_scale_changed(0.25, 0.250001));
    }

    #[test]
    fn end_boundary_and_infinite_tangents() {
        let end = Lifetime {
            duration: 1.0,
            elapsed: 1.000001,
        };
        assert!(end.valid());
        assert_eq!(end.progress(), 1.0);
        let left = CurvePoint {
            time: 0.0,
            value: 0.75,
            tangent: f64::INFINITY,
            weight: 0.0,
        };
        let right = CurvePoint {
            time: 1.0,
            value: 0.2,
            tangent: 2.0,
            weight: 0.5,
        };
        assert_eq!(evaluate_segment(left, right, 0.99), 0.75);
    }
}
