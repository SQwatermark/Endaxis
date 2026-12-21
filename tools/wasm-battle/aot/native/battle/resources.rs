//! 对应 combatResourceExecution、sharedSpGainModifiers 和 combatVitalsExecution。
//! 状态随战斗切面复制。集合与计时器使用当前分支的对象引用，数值原地更新，不保留副本。

const SP_EPSILON: f64 = 0.0001;
const ENERGY_EPSILON: f32 = 0.00001;
const POISE_EPSILON: f64 = 0.00001;

#[derive(Default)]
pub struct Modifiers {
    pub addition: f64,
    pub multiplier: f64,
}

impl Modifiers {
    pub fn apply(self, base: f64) -> f64 {
        (base + self.addition) * (1.0 + self.multiplier).max(0.0)
    }
}

pub struct Change {
    pub base: f64,
    pub requested: f64,
    pub previous: f64,
    pub current: f64,
}

impl Change {
    pub fn actual(&self) -> f64 {
        self.current - self.previous
    }
}

#[derive(Clone, Copy)]
pub struct HealthDamage {
    pub requested: f64,
    pub actual: f64,
    pub previous: f64,
    pub current: f64,
}

#[derive(Clone)]
pub struct Resources<T> {
    pub dash_energy: T,
    pub sp: f64,
    pub max_sp: f64,
    pub returned_sp: f64,
    pub sp_recovery_per_second: f64,
    pub sp_recovery_pause_duration: f64,
    pub sp_recovery_pause_remaining: f64,
    pub ultimate_energy_system_unlocked: bool,
    pub normal_skill_ultimate_energy: T,
    pub squad: T,
    pub operators: T,
    pub base_ultimate_recovery_restrictions: T,
    pub ultimate_recovery_restriction_handles: T,
    pub next_ultimate_recovery_restriction_handle: f64,
    pub shared_sp_gain_modifiers: T,
    pub shared_sp_recovery_modifiers: T,
}

#[derive(Clone)]
pub struct Vitals<T> {
    pub health: f64,
    pub poise: f64,
    pub poise_immune: bool,
    pub max_health: f64,
    pub max_poise: f64,
    pub poise_knot_thresholds: T,
    pub poise_recovery_time: f64,
    pub poise_recovery_time_multiplier: f64,
    pub poise_broken_end_time: f64,
    pub stop_poise_recovery: bool,
    pub has_poise_broken_tag: bool,
    pub poise_recovery_timer: T,
    pub poise_broken_end_timer: T,
    pub health_floors: T,
    pub next_health_floor_id: f64,
}

impl<T> Resources<T> {
    pub fn gain(&mut self, base: f64, efficiency: f64, refund: bool) -> Change {
        let previous = self.sp;
        let requested = base * efficiency;
        self.sp = self.max_sp.min(previous + requested);
        if refund {
            self.returned_sp += self.sp - previous;
        }
        Change {
            base,
            requested,
            previous,
            current: self.sp,
        }
    }

    pub fn recovery(&self, delta: f64) -> Recovery<T>
    where
        T: Copy,
    {
        if self.sp_recovery_pause_remaining > SP_EPSILON {
            Recovery::Paused(self.sp_recovery_pause_remaining - delta)
        } else {
            Recovery::Active(
                self.shared_sp_recovery_modifiers,
                self.sp_recovery_per_second,
            )
        }
    }

    pub fn recover(&mut self, requested: f64) -> Change {
        let change = self.gain(requested, 1.0, false);
        let overflow = requested - change.actual();
        if self.returned_sp > SP_EPSILON && overflow > SP_EPSILON {
            self.returned_sp = (self.returned_sp - overflow).max(0.0);
        }
        change
    }

    pub fn pay(&mut self, cost: f64, force: bool) -> Option<(Change, f64)> {
        if cost <= SP_EPSILON {
            return None;
        }
        let previous = self.sp;
        self.sp -= cost;
        if !force {
            self.sp = self.sp.max(0.0);
        }
        let refunded = self.returned_sp.min(cost);
        self.returned_sp -= refunded;
        self.sp_recovery_pause_remaining = self.sp_recovery_pause_duration;
        Some((
            Change {
                base: -cost,
                requested: -cost,
                previous,
                current: self.sp,
            },
            cost - refunded,
        ))
    }
}

/// 暂停倒计时在该帧内过零也不恢复，允许留下负的剩余值。
pub enum Recovery<T> {
    Paused(f64),
    Active(T, f64),
}

pub fn affordable(balance: f64, cost: f64) -> bool {
    balance + SP_EPSILON >= cost
}

pub fn squad_energy(coefficient: f64, cost: f64, per_sp: f64) -> f64 {
    (coefficient as f32 * cost as f32 * per_sp as f32) as f64
}

/// 乘数和能量上限是双精度属性。每次乘完再转回 float，不能直接把属性转成 float。
pub fn energy_request(base: f64, multiplier: f64, percent_of: f64, coefficient: f64) -> f64 {
    let value = (base as f32 as f64 * multiplier) as f32;
    let value = (value as f64 * percent_of) as f32;
    (value as f64 * coefficient) as f32 as f64
}

/// 许可判断使用裁剪前的金额。裁剪后仍需用 float 的差值判断是否实际写入。
pub fn set_energy(balance: f64, amount: f64, maximum: f64) -> Option<f64> {
    let clamped = (maximum as f32).min((amount as f32).max(0.0));
    let difference = (clamped as f64 - balance) as f32;
    if difference.abs() <= ENERGY_EPSILON {
        None
    } else {
        Some(clamped as f64)
    }
}

pub struct DashEnergy {
    pub spent: f64,
    pub overdraft: bool,
    pub capacity: Option<f64>,
}

impl DashEnergy {
    pub fn consume(&mut self) -> bool {
        if self.overdraft {
            return false;
        }
        self.spent = (self.spent + 1.0) as f32 as f64;
        if let Some(max) = self.capacity {
            if self.spent > max {
                self.spent = max;
                self.overdraft = true;
            }
        }
        true
    }

    pub fn recover(&mut self, amount: f64, allow_overdraft: bool) -> f64 {
        if self.overdraft && !allow_overdraft {
            return 0.0;
        }
        if allow_overdraft {
            self.overdraft = false;
        }
        let previous = self.spent;
        self.spent = (previous - amount).max(0.0) as f32 as f64;
        (previous - self.spent) as f32 as f64
    }
}

pub fn take_damage(health: f64, amount: f64, floor: f64) -> f64 {
    // 当前生命低于新安装的下限时，受伤不能反向治疗。
    health.min(floor.max(health - amount.max(0.0)))
}

pub fn heal(health: f64, amount: f64, maximum: f64) -> f64 {
    maximum.min(health + amount.max(0.0))
}

pub fn rescale_health(health: f64, previous: f64, maximum: f64, floor: f64) -> f64 {
    let scaled = if previous == 0.0 || maximum == 0.0 {
        0.0
    } else {
        maximum.min((health / previous * maximum).max(0.0))
    };
    if scaled < health {
        health.min(scaled.max(maximum.min(floor)))
    } else {
        scaled
    }
}

pub fn rescale_poise(poise: f64, previous: f64, maximum: f64) -> Option<f64> {
    let old = previous as f32;
    let new = maximum as f32;
    let scaled = if old == 0.0 || new == 0.0 {
        0.0
    } else {
        (poise / old as f64) as f32 * new
    };
    scaled
        .is_finite()
        .then(|| maximum.min((scaled as f64).max(0.0)))
}

pub fn has_poise(maximum: f64) -> bool {
    maximum > POISE_EPSILON
}

pub fn can_break(poise: f64) -> bool {
    poise.abs() <= POISE_EPSILON
}

pub fn adjust_poise(poise: f64, maximum: f64, delta: f64) -> f64 {
    let next = maximum.min((poise + delta).max(0.0));
    if (next - poise).abs() > POISE_EPSILON {
        next
    } else {
        poise
    }
}

pub fn knot_broken(lost_ratio: f64, threshold: f64) -> bool {
    lost_ratio >= threshold - POISE_EPSILON
}

impl<T> Vitals<T> {
    pub fn has_poise(&self) -> bool {
        has_poise(self.max_poise)
    }

    pub fn lose_health(&mut self, value: f64, floor: f64) -> HealthDamage {
        let previous = self.health;
        let requested = value.max(0.);
        self.health = take_damage(previous, requested, floor);
        HealthDamage {
            requested,
            actual: previous - self.health,
            previous,
            current: self.health,
        }
    }

    pub fn heal(&mut self, requested: f64) -> (f64, f64) {
        let previous = self.health;
        self.health = heal(previous, requested, self.max_health);
        (previous, self.health)
    }

    pub fn change_max_health(&mut self, maximum: f64, previous: f64, floor: f64) -> f64 {
        let before = self.health;
        self.max_health = maximum;
        self.health = rescale_health(before, previous, maximum, floor);
        before
    }

    pub fn change_max_poise(&mut self, maximum: f64, previous: f64) -> Option<()> {
        self.poise = rescale_poise(self.poise, previous, maximum)?;
        self.max_poise = maximum;
        Some(())
    }

    pub fn apply_delta(&mut self, delta: f64) -> Option<f64> {
        if !self.has_poise() {
            return Some(0.);
        }
        if !delta.is_finite() {
            return None;
        }
        let before = self.poise;
        self.poise = adjust_poise(before, self.max_poise, delta);
        Some(self.poise - before)
    }

    pub fn recover_poise(&mut self) -> f64 {
        self.poise = self.max_poise;
        if self.poise_broken_end_time <= 0. {
            self.has_poise_broken_tag = false;
        }
        self.poise_broken_end_time
    }
}
