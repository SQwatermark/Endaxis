//! 对应 playerActiveDamage、breakingAttackDamage、damageScale 和 poiseDamage。
//! 结算中不重新抽样。真实伤害只跳过防御与抗性，固定伤害和生命流失走原始值路径。

const EPSILON: f64 = 0.00001;

pub fn critical_hit(rate: f64, sample: f64) -> Result<bool, &'static str> {
    if !(0.0..=1.0).contains(&sample) {
        return Err("critical sample must be between 0 and 1");
    }
    Ok(rate > EPSILON && rate + EPSILON >= sample)
}

pub fn defense_multiplier(ignore: bool, defense: f64) -> f64 {
    if ignore {
        1.0
    } else if defense >= -EPSILON {
        1.0 / (1.0 + 0.01 * defense)
    } else {
        2.0 - 0.99_f64.powf(-defense)
    }
}

pub fn resistance_multiplier(applies: bool, percent: f64, taken: f64) -> f64 {
    if !applies {
        return 1.0;
    }
    let value = (1.0 - percent / 100.0) * taken;
    if value.is_nan() {
        value
    } else {
        value.max(0.0)
    }
}

pub fn breaking_attack(attack: f64, taken: f64, scale: f64, multiplier: f64) -> f64 {
    let scaled = (attack * taken) as f32;
    (scale as f32 * multiplier as f32 * scaled) as f64
}

pub fn modify_scale(previous: f64, addition: f64, product: bool) -> f64 {
    if product {
        previous * (1.0 + addition)
    } else {
        previous + addition
    }
}

pub fn zone_value(attacker: f64, defender: f64) -> f64 {
    let value = attacker * defender;
    if value < 0.0 || value.is_nan() {
        0.0
    } else {
        value
    }
}

/// 一次命中的双方乘区。区间次序由正式契约的 DAMAGE_SCALE_ZONES 决定。
pub struct Scales<const N: usize> {
    pub attacker: [f64; N],
    pub defender: [f64; N],
}

impl<const N: usize> Default for Scales<N> {
    fn default() -> Self {
        Self {
            attacker: [1.; N],
            defender: [1.; N],
        }
    }
}

impl<const N: usize> Scales<N> {
    pub fn modify(&mut self, defender: bool, index: usize, product: bool, addition: f64) {
        let slots = if defender {
            &mut self.defender
        } else {
            &mut self.attacker
        };
        slots[index] = modify_scale(slots[index], addition, product);
    }
    pub fn zone(&self, index: usize) -> f64 {
        zone_value(self.attacker[index], self.defender[index])
    }
    pub fn total(&self) -> f64 {
        (0..N).fold(1., |v, i| v * self.zone(i))
    }
}

pub fn same_scale(scale: f64, base: f64) -> bool {
    (scale - base).abs() <= EPSILON * base.abs().max(1.)
}

pub struct Attack {
    pub raw: bool,
    pub value: f64,
    pub rate: f64,
    pub sample: f64,
    pub critical_increase: f64,
    pub defense: f64,
    pub resistance: f64,
    pub weakness: f64,
    pub shelter: f64,
    pub extension: f64,
    pub ignite: f64,
    pub physical: f64,
}

#[derive(Clone, Copy)]
pub struct Formula {
    pub value: f64,
    pub critical: bool,
    pub critical_multiplier: f64,
    pub defense: f64,
    pub resistance: f64,
    pub weakness_shelter: f64,
    pub extension: f64,
    pub ignite: f64,
    pub physical: f64,
}

pub struct Hit {
    pub result: Formula,
    pub non_critical: f64,
    pub critical: f64,
    pub expectation_multiplier: f64,
    pub expected: f64,
    pub triggers_critical: bool,
}

impl Attack {
    pub fn raw(value: f64) -> Self {
        Self {
            raw: true,
            value,
            rate: 0.0,
            sample: 0.0,
            critical_increase: 0.0,
            defense: 1.0,
            resistance: 1.0,
            weakness: 1.0,
            shelter: 0.0,
            extension: 1.0,
            ignite: 1.0,
            physical: 1.0,
        }
    }

    pub fn calculate(&self, forced: Option<bool>) -> Result<Formula, &'static str> {
        let critical = if self.raw {
            false
        } else if let Some(value) = forced {
            value
        } else {
            critical_hit(self.rate, self.sample)?
        };
        let critical_multiplier = if critical {
            1.0 + self.critical_increase
        } else {
            1.0
        };
        let shelter = 1.0 - self.shelter;
        // 输出的虚弱庇护倍率只用于展示，公式仍按原来的顺序逐项乘算。
        let value = if self.raw {
            self.value
        } else {
            self.weakness
                * self.value
                * critical_multiplier
                * self.defense
                * shelter
                * self.resistance
                * self.extension
                * self.ignite
                * self.physical
        };
        Ok(Formula {
            value,
            critical,
            critical_multiplier,
            defense: self.defense,
            resistance: self.resistance,
            weakness_shelter: self.weakness * shelter,
            extension: self.extension,
            ignite: self.ignite,
            physical: self.physical,
        })
    }

    pub fn resolve(
        &self,
        can_critical: bool,
        force: Option<bool>,
        expected_mode: bool,
        transfer: f64,
    ) -> Result<Hit, &'static str> {
        let forced = if can_critical { force } else { Some(false) };
        let mut result = self.calculate(forced)?;
        result.value *= transfer;
        // 暴击倍率允许为零，此时必须用同一次攻击的快照重算非暴击结果。
        let non_critical = if result.critical_multiplier == 0.0 {
            self.calculate(Some(false))?.value * transfer
        } else {
            result.value / result.critical_multiplier
        };
        let critical = non_critical * (1.0 + self.critical_increase);
        let rate = if can_critical {
            self.rate.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let expectation_multiplier = 1.0 + rate * self.critical_increase;
        let expected = non_critical * expectation_multiplier;
        let triggers_critical = forced.unwrap_or(expected_mode || result.critical);
        if expected_mode && forced.is_none() {
            result.value = expected;
            result.critical = false;
            result.critical_multiplier = expectation_multiplier;
        }
        Ok(Hit {
            result,
            non_critical,
            critical,
            expectation_multiplier,
            expected,
            triggers_critical,
        })
    }
}

pub fn poise_damage(base: f64, output: f64, taken: f64) -> f64 {
    base * output * taken
}

pub fn negligible_poise(delta: f64) -> bool {
    delta.abs() <= EPSILON
}

pub fn may_kill(allowed: bool, health: f64, value: f64) -> bool {
    allowed && health > 0.0 && value >= health
}
