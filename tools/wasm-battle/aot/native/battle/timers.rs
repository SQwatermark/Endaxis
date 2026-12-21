//! periodicTimerExecution.ts 与 skillCooldownExecution.ts。
//! Timer 是切面中的单周期计时器，冷却预占由多个技能共用的账本持有。
const READY_EPSILON: f64 = 0.00001;
pub type TimerResult<T> = Result<T, &'static str>;

fn nonnegative(value: f64) -> f64 {
    if value <= 0.0 {
        0.0
    } else {
        value
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timer {
    pub period: f64,
    pub remaining: f64,
    pub passed: f64,
}

impl Default for Timer {
    fn default() -> Self {
        Self {
            period: -1.0,
            remaining: -1.0,
            passed: 0.0,
        }
    }
}

impl Timer {
    pub fn valid(self) -> bool {
        self.period > 0.0
    }
    pub fn ready(self) -> bool {
        self.remaining.abs() <= READY_EPSILON
    }
    pub fn progress(self) -> f64 {
        if self.period == 0.0 {
            return 1.0;
        }
        let value = 1.0 - self.remaining / self.period;
        if value >= 1.0 {
            1.0
        } else {
            nonnegative(value)
        }
    }
    pub fn reset(&mut self, period: f64, wait_first: bool) {
        self.period = nonnegative(period);
        self.remaining = if wait_first { self.period } else { 0.0 };
        self.passed = 0.0;
    }
    pub fn set_remaining(&mut self, remaining: f64) -> TimerResult<()> {
        if !self.valid() {
            return Err("cannot set remaining time on an invalid timer");
        }
        if !remaining.is_finite() || remaining < 0.0 {
            return Err("timer remaining time must be a non-negative finite number");
        }
        self.remaining = remaining;
        self.passed = nonnegative(self.period - remaining);
        Ok(())
    }
    pub fn invalidate(&mut self) {
        self.period = -1.0;
        self.remaining = -1.0;
    }
    pub fn update(&mut self, delta: f64) -> TimerResult<bool> {
        if delta < 0.0 {
            return Err("timer delta must not be negative");
        }
        self.remaining -= delta;
        self.passed += delta;
        if self.remaining > 0.0 {
            return Ok(false);
        }
        self.remaining = 0.0;
        self.passed = self.period;
        Ok(true)
    }
    fn set_frames(&mut self, frames: f64) -> TimerResult<bool> {
        if !frames.is_finite() || frames < 0.0 {
            return Err("skill cooldown frames must be a non-negative finite number");
        }
        if frames > self.period + READY_EPSILON {
            self.period = frames;
        }
        if self.period <= 0.0 {
            self.reset(0.0, false);
        } else {
            self.set_remaining(frames)?;
        }
        Ok(true)
    }
    pub fn refund(&mut self, base: f64, commit: f64) -> bool {
        if self.passed >= commit - READY_EPSILON {
            return false;
        }
        self.reset(base, false);
        true
    }
}

pub fn check_program(period: f64, commit: Option<f64>) -> TimerResult<()> {
    if !period.is_finite() || period < 0.0 {
        return Err("skill cooldown period must be a non-negative finite frame count");
    }
    if let Some(frame) = commit {
        if !frame.is_finite() || frame < 0.0 || frame.fract() != 0.0 {
            return Err("skill cooldown commit frame must be a non-negative integer");
        }
    }
    Ok(())
}

/// 复现 Math.fround(maxPassedTime) < Math.fround(Math.fround(startCdFrame) / FPS)。
pub fn before_commit(passed_seconds: f64, commit_frame: f64, fps: f64) -> TimerResult<bool> {
    if !passed_seconds.is_finite() || !commit_frame.is_finite() {
        return Err("skill cooldown values must be finite");
    }
    Ok((passed_seconds as f32) < ((commit_frame as f32 as f64) / fps) as f32)
}

#[derive(Clone, Copy)]
pub enum Change {
    Advance(f64),
    ReduceRatio(f64),
    ReduceFrames(f64),
    SetRatio(f64),
    SetProgress(f64),
    SetFrames(f64),
}

impl Change {
    /// TS 在查找可选计时器之前校验输入，未配置冷却时非法参数也报错。
    pub fn validate(self) -> TimerResult<()> {
        let (value, message) = match self {
            Self::Advance(n) => (
                n,
                "cooldown delta frames must be a non-negative finite number",
            ),
            Self::ReduceRatio(n) => (
                n,
                "skill cooldown reduction ratio must be a non-negative finite number",
            ),
            Self::ReduceFrames(n) => (
                n,
                "skill cooldown reduction frames must be non-negative and finite",
            ),
            Self::SetRatio(n) => (
                n,
                "skill cooldown ratio must be a non-negative finite number",
            ),
            Self::SetProgress(n) => {
                return if (0.0..=1.0).contains(&n) {
                    Ok(())
                } else {
                    Err("skill cooldown progress must be a finite number between 0 and 1")
                }
            }
            Self::SetFrames(n) => (
                n,
                "skill cooldown frames must be a non-negative finite number",
            ),
        };
        if !value.is_finite() || value < 0.0 {
            Err(message)
        } else {
            Ok(())
        }
    }

    pub fn apply(self, timer: &mut Timer) -> TimerResult<bool> {
        match self {
            Self::Advance(_) | Self::ReduceRatio(_) | Self::ReduceFrames(_) if timer.ready() => {
                Ok(false)
            }
            Self::Advance(delta) => timer.update(delta),
            Self::ReduceRatio(ratio) => {
                timer.set_remaining(nonnegative(timer.remaining - timer.period * ratio))?;
                Ok(true)
            }
            Self::ReduceFrames(frames) => {
                timer.update(frames)?;
                Ok(true)
            }
            Self::SetRatio(ratio) => timer.set_frames(timer.period * ratio),
            Self::SetProgress(progress) => timer.set_frames(timer.period * (1.0 - progress)),
            Self::SetFrames(frames) => timer.set_frames(frames),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Snapshot {
    pub configured: bool,
    pub ready: bool,
    pub remaining_frames: f64,
    pub progress: f64,
}

impl Snapshot {
    pub fn read(timer: Option<Timer>) -> Self {
        match timer {
            Some(t) => Self {
                configured: t.valid(),
                ready: t.ready(),
                remaining_frames: nonnegative(t.remaining),
                progress: t.progress(),
            },
            None => Self {
                configured: false,
                ready: true,
                remaining_frames: 0.0,
                progress: 1.0,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalidate_keeps_passed_and_reset_clears_it() {
        let mut timer = Timer::default();
        timer.reset(10.0, true);
        assert_eq!(timer.update(3.0), Ok(false));
        timer.invalidate();
        assert_eq!(timer.passed, 3.0);
        assert!(!timer.valid());
        timer.reset(10.0, false);
        assert!(timer.ready());
        assert_eq!(timer.passed, 0.0);
    }

    #[test]
    fn reductions_report_change_while_advance_reports_completion() {
        let mut timer = Timer::default();
        timer.reset(0.0, false);
        assert_eq!(Change::SetFrames(15.0).apply(&mut timer), Ok(true));
        assert_eq!(timer.period, 15.0);
        assert_eq!(Change::ReduceFrames(4.0).apply(&mut timer), Ok(true));
        assert_eq!(Change::Advance(1.0).apply(&mut timer), Ok(false));
        assert_eq!(Change::ReduceRatio(0.5).apply(&mut timer), Ok(true));
        assert_eq!(timer.remaining, 2.5);
        assert_eq!(Change::Advance(2.5).apply(&mut timer), Ok(true));
        assert_eq!(Change::Advance(1.0).apply(&mut timer), Ok(false));
    }

    #[test]
    fn cast_check_and_refund_use_different_boundaries() {
        let mut timer = Timer::default();
        timer.reset(40.0, true);
        timer.update(9.999999).unwrap();
        assert!(before_commit(timer.passed / 30.0, 10.0, 30.0).unwrap());
        assert!(!timer.refund(40.0, 10.0));
        assert_eq!(before_commit(10.0 / 30.0, 10.0, 30.0), Ok(false));
    }
}
