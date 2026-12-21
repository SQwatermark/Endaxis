//! Buff 的寿命、层数与周期触发。回调可以同步修改当前 Buff，只有单次读写持有状态借用。

pub(super) const LIFETIME_EPSILON: f64 = 0.00001;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BuffFinishReason {
    Lifetime,
    Ignite,
    Early,
    Dispelled,
    Absorbed,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BuffLifecycle {
    pub affix_skill_cast_id: u32,
    pub passed_time: f64,
    /// None 表示无限寿命。
    pub remaining_duration: Option<f64>,
    pub timed_growth_period: Option<f64>,
    pub timed_growth_remaining: f64,
    pub started: bool,
    pub enabled: bool,
    pub finished: bool,
    pub finishing: bool,
    pub time_paused: bool,
    pub finishable: bool,
    pub applied_tags: bool,
    pub applied_extend_tags: bool,
    pub finish_reason: Option<BuffFinishReason>,
    pub released: bool,
    pub recycled: bool,
    /// 限量结束允许传入非负小数，按实际扣除量保留余层。
    pub enhance_count: f64,
}

impl Default for BuffLifecycle {
    fn default() -> Self {
        Self {
            affix_skill_cast_id: 0,
            passed_time: 0.0,
            remaining_duration: None,
            timed_growth_period: None,
            timed_growth_remaining: 0.0,
            started: false,
            enabled: false,
            finished: false,
            finishing: false,
            time_paused: false,
            finishable: true,
            applied_tags: false,
            applied_extend_tags: false,
            finish_reason: None,
            released: false,
            recycled: false,
            enhance_count: 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BuffTrigger {
    pub interval_seconds: Option<f64>,
    pub remaining_seconds: f64,
    /// 负数为无限触发。使用与 TS 相同的精度，递减越过安全整数边界时保持计数一致。
    pub remaining_count: f64,
}

pub trait BuffLifecycleHost {
    type Error;

    fn update<T>(&self, f: impl FnOnce(&mut BuffLifecycle) -> T) -> T;
}

pub trait BuffEnhanceHost: BuffLifecycleHost {
    fn changed(&self) -> Result<(), Self::Error>;
    fn refresh_attributes(&self) -> Result<(), Self::Error>;
}

pub trait BuffDecreaseHost: BuffEnhanceHost {
    fn finish(&self) -> Result<bool, Self::Error>;
    fn refresh_stacking(&self) -> Result<(), Self::Error>;
    fn notify(&self) -> Result<(), Self::Error>;
}

pub trait BuffFinishHost: BuffLifecycleHost {
    fn add_extend_tags(&self) -> Result<(), Self::Error>;
    fn finish_action(&self) -> Result<(), Self::Error>;
    fn end_during_enable(&self) -> Result<(), Self::Error>;
    fn finish_children(&self) -> Result<(), Self::Error>;
    fn remove_extend_tags(&self) -> Result<(), Self::Error>;
    fn refresh_stacking(&self) -> Result<(), Self::Error>;
    fn unregister_modifiers(&self) -> Result<(), Self::Error>;
    fn notify_finished(&self) -> Result<(), Self::Error>;
}

pub trait BuffTickHost: BuffLifecycleHost {
    fn invalid_delta(&self) -> Self::Error;
    fn has_tick_actions(&self) -> bool {
        true
    }
    fn trigger(&self, _elapsed: f64) -> Result<(), Self::Error> {
        Ok(())
    }
    fn tick_during_enable(&self, _elapsed: f64) -> Result<(), Self::Error> {
        Ok(())
    }
    fn can_timed_grow(&self) -> Result<bool, Self::Error>;
    fn grow_timed(&self) -> Result<bool, Self::Error>;
    fn finish_lifetime(&self) -> Result<(), Self::Error>;
}

pub trait BuffTriggerHost {
    type Error;

    fn update_trigger<T>(&self, f: impl FnOnce(&mut BuffTrigger) -> T) -> T;
    fn is_enabled(&self) -> Result<bool, Self::Error>;
    fn trigger(&self) -> Result<(), Self::Error>;
}

/// 同步推进停在第一次需要调用宿主的位置。回调结束后重新读取同一份生命周期。
pub enum Tick {
    Done,
    Invalid,
    Actions(f64),
    Growth(f64),
    Expired,
}

impl BuffLifecycle {
    pub fn refresh_duration(&mut self, incoming: Option<f64>) {
        self.remaining_duration = match (self.remaining_duration, incoming) {
            (Some(current), Some(next)) if next > current + LIFETIME_EPSILON => Some(next),
            (Some(current), Some(_)) => Some(current),
            _ => None,
        };
    }

    pub fn extend_duration(&mut self, incoming: Option<f64>) {
        self.remaining_duration = match (self.remaining_duration, incoming) {
            (Some(current), Some(extra)) => Some(current + extra),
            _ => None,
        };
    }

    pub fn set_finite_duration(&mut self, duration: f64) {
        if self.remaining_duration.is_some() {
            self.remaining_duration = Some(if duration <= 0.0 { 0.0 } else { duration });
        }
    }

    pub fn enhance<H: BuffEnhanceHost>(host: &H) -> Result<(), H::Error> {
        host.update(|state| state.enhance_count += 1.0);
        // 层数变化事件可以读到新层数及上一次的属性修正。
        host.changed()?;
        host.refresh_attributes()
    }

    pub fn decrease_enhancements<H: BuffDecreaseHost>(
        host: &H,
        count: f64,
    ) -> Result<bool, H::Error> {
        let (finished, layers) = host.update(|state| (state.finished, state.enhance_count));
        if finished || count <= 0.0 {
            return Ok(false);
        }
        if layers <= count {
            return host.finish();
        }
        host.update(|state| state.enhance_count -= count);
        host.changed()?;
        host.refresh_attributes()?;
        host.refresh_stacking()?;
        host.notify()?;
        Ok(true)
    }

    pub fn finish<H: BuffFinishHost>(host: &H, reason: BuffFinishReason) -> Result<bool, H::Error> {
        let (busy, finishable) = host.update(|s| (s.finished || s.finishing, s.finishable));
        if busy {
            return Ok(false);
        }
        if !finishable {
            host.add_extend_tags()?;
            return Ok(false);
        }

        host.update(|state| {
            state.finishing = true;
            state.finish_reason = Some(reason);
        });
        host.finish_action()?;
        host.end_during_enable()?;
        // 结束动作本身可以禁用 Buff，只有此时仍启用的修正才需要注销。
        let had_registered_modifiers = host.update(|state| {
            let enabled = state.enabled;
            state.enabled = false;
            state.finished = true;
            enabled
        });
        host.finish_children()?;
        host.remove_extend_tags()?;
        host.refresh_stacking()?;
        if had_registered_modifiers {
            host.unregister_modifiers()?;
        }
        host.update(|state| state.finishing = false);
        host.notify_finished()?;
        Ok(true)
    }

    #[inline]
    pub fn lifetime(&mut self, elapsed: f64) -> Tick {
        if self.timed_growth_period.is_some() {
            return Tick::Growth(elapsed);
        }
        if let Some(remaining) = &mut self.remaining_duration {
            *remaining -= elapsed;
            if *remaining <= LIFETIME_EPSILON {
                return Tick::Expired;
            }
        }
        Tick::Done
    }

    #[inline]
    pub fn begin_tick(&mut self, delta: f64, callbacks: bool) -> Tick {
        if self.finished {
            return Tick::Done;
        }
        if !delta.is_finite() {
            return Tick::Invalid;
        }
        let elapsed = if self.time_paused || delta <= 0.0 {
            0.0
        } else {
            delta
        };
        self.passed_time += elapsed;
        if self.enabled && callbacks {
            Tick::Actions(elapsed)
        } else {
            self.lifetime(elapsed)
        }
    }

    pub fn tick<H: BuffTickHost>(host: &H, delta: f64) -> Result<(), H::Error> {
        let callbacks = host.has_tick_actions();
        let next = host.update(|state| state.begin_tick(delta, callbacks));
        Self::resume(host, next, |elapsed| host.trigger(elapsed))
    }

    pub fn resume<H: BuffTickHost>(
        host: &H,
        mut next: Tick,
        trigger: impl FnOnce(f64) -> Result<(), H::Error>,
    ) -> Result<(), H::Error> {
        // 两类回调共用最初的启用判定。回调可以改写时长或成长周期，返回后再读取。
        if let Tick::Actions(elapsed) = next {
            trigger(elapsed)?;
            host.tick_during_enable(elapsed)?;
            next = host.update(|state| state.lifetime(elapsed));
        }
        match next {
            Tick::Invalid => Err(host.invalid_delta()),
            Tick::Expired => host.finish_lifetime(),
            Tick::Growth(elapsed) => Self::tick_growth(host, elapsed),
            Tick::Done => Ok(()),
            Tick::Actions(_) => unreachable!(),
        }
    }

    fn tick_growth<H: BuffTickHost>(host: &H, elapsed: f64) -> Result<(), H::Error> {
        if !host.can_timed_grow()? {
            return Ok(());
        }
        host.update(|s| s.timed_growth_remaining -= elapsed);
        while host.update(|s| {
            s.timed_growth_period.is_some() && s.timed_growth_remaining <= LIFETIME_EPSILON
        }) {
            if host.grow_timed()? {
                host.update(|s| {
                    if let Some(period) = s.timed_growth_period {
                        s.timed_growth_remaining += period;
                    }
                });
                if host.can_timed_grow()? {
                    continue;
                }
            }
            // 达到上限或本次增长失败后，下一次从完整周期开始。
            host.update(|s| {
                if let Some(period) = s.timed_growth_period {
                    s.timed_growth_remaining = period;
                }
            });
            break;
        }
        Ok(())
    }
}

impl BuffTrigger {
    #[inline]
    pub fn due(&mut self, delta_time: f64) -> u64 {
        let Some(interval) = self.interval_seconds else {
            return 0;
        };
        if self.remaining_count == 0.0 {
            return 0;
        }
        self.remaining_seconds -= delta_time;
        if self.remaining_seconds > LIFETIME_EPSILON {
            return 0;
        }
        // Math.max 遇到 NaN 会保留 NaN，使本次触发次数为零。f64::max 会改取另一项。
        let missed = (-self.remaining_seconds / interval).trunc();
        let count = if missed < 0.0 { 1.0 } else { missed + 1.0 };
        self.remaining_seconds += count * interval;
        count as u64
    }
    pub fn advance<H: BuffTriggerHost>(host: &H, delta_time: f64) -> Result<(), H::Error> {
        let count = host.update_trigger(|state| state.due(delta_time));
        Self::dispatch(host, count)
    }
    pub fn dispatch<H: BuffTriggerHost>(host: &H, count: u64) -> Result<(), H::Error> {
        // 整帧的触发进度已推进。每次回调都可能禁用宿主或改写剩余次数。
        for _ in 0..count {
            if host.update_trigger(|s| s.remaining_count == 0.0) || !host.is_enabled()? {
                break;
            }
            host.update_trigger(|s| s.remaining_count -= 1.0);
            host.trigger()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Host {
        life: RefCell<BuffLifecycle>,
        timer: RefCell<BuffTrigger>,
        events: RefCell<Vec<&'static str>>,
        on_trigger: Option<fn(&Host)>,
    }

    type TestResult<T = ()> = Result<T, &'static str>;

    impl Host {
        fn record(&self, name: &'static str) -> TestResult {
            self.events.borrow_mut().push(name);
            Ok(())
        }
    }

    impl BuffLifecycleHost for Host {
        type Error = &'static str;

        fn update<T>(&self, f: impl FnOnce(&mut BuffLifecycle) -> T) -> T {
            f(&mut self.life.borrow_mut())
        }
    }

    impl BuffFinishHost for Host {
        fn add_extend_tags(&self) -> TestResult {
            self.record("extend")
        }
        fn finish_action(&self) -> TestResult {
            assert!(self.update(|s| s.finishing && !s.finished));
            assert!(!BuffLifecycle::finish(self, BuffFinishReason::Early)?);
            self.record("finish")
        }
        fn end_during_enable(&self) -> TestResult {
            self.record("end")
        }
        fn finish_children(&self) -> TestResult {
            assert!(self.update(|s| s.finished && !s.enabled && s.finishing));
            self.record("children")
        }
        fn remove_extend_tags(&self) -> TestResult {
            self.record("remove")
        }
        fn refresh_stacking(&self) -> TestResult {
            self.record("stacking")
        }
        fn unregister_modifiers(&self) -> TestResult {
            self.record("unregister")
        }
        fn notify_finished(&self) -> TestResult {
            assert!(!self.update(|s| s.finishing));
            self.record("finished")
        }
    }

    impl BuffEnhanceHost for Host {
        fn changed(&self) -> TestResult {
            self.record("changed")
        }
        fn refresh_attributes(&self) -> TestResult {
            self.record("attributes")
        }
    }

    impl BuffDecreaseHost for Host {
        fn finish(&self) -> TestResult<bool> {
            BuffLifecycle::finish(self, BuffFinishReason::Absorbed)
        }
        fn refresh_stacking(&self) -> TestResult {
            self.record("decreased")
        }
        fn notify(&self) -> TestResult {
            self.record("notify")
        }
    }

    impl BuffTriggerHost for Host {
        type Error = &'static str;
        fn update_trigger<T>(&self, f: impl FnOnce(&mut BuffTrigger) -> T) -> T {
            f(&mut self.timer.borrow_mut())
        }
        fn is_enabled(&self) -> TestResult<bool> {
            Ok(self.update(|s| s.enabled))
        }
        fn trigger(&self) -> TestResult {
            if let Some(f) = self.on_trigger {
                f(self);
            }
            self.record("trigger")
        }
    }

    impl BuffTickHost for Host {
        fn invalid_delta(&self) -> Self::Error {
            "buff delta time must be finite"
        }
        fn trigger(&self, elapsed: f64) -> TestResult {
            BuffTrigger::advance(self, elapsed)
        }
        fn tick_during_enable(&self, elapsed: f64) -> TestResult {
            self.record(if elapsed == 0.0 { "paused" } else { "tick" })
        }
        fn can_timed_grow(&self) -> TestResult<bool> {
            Ok(self.update(|s| s.enhance_count < 3.0))
        }
        fn grow_timed(&self) -> TestResult<bool> {
            BuffLifecycle::enhance(self)?;
            Ok(true)
        }
        fn finish_lifetime(&self) -> TestResult {
            BuffLifecycle::finish(self, BuffFinishReason::Lifetime)?;
            Ok(())
        }
    }

    #[test]
    fn finite_and_infinite_duration() {
        let mut state = BuffLifecycle::default();
        state.set_finite_duration(2.0);
        state.refresh_duration(Some(1.0));
        state.extend_duration(Some(1.0));
        assert_eq!(state.remaining_duration, None);
        state.remaining_duration = Some(1.0);
        state.refresh_duration(Some(1.0 + LIFETIME_EPSILON));
        assert_eq!(state.remaining_duration, Some(1.0));
        state.refresh_duration(Some(2.0));
        state.extend_duration(Some(0.5));
        assert_eq!(state.remaining_duration, Some(2.5));
        state.set_finite_duration(-1.0);
        assert_eq!(state.remaining_duration, Some(0.0));
        state.refresh_duration(None);
        assert_eq!(state.remaining_duration, None);
    }

    #[test]
    fn paused_ticks_keep_actions_and_finish_only_once() -> TestResult {
        let host = Host::default();
        host.update(|s| {
            s.enabled = true;
            s.time_paused = true;
            s.remaining_duration = Some(0.25);
        });
        let paused = *host.life.borrow();
        BuffLifecycle::tick(&host, 1.0)?;
        assert_eq!(*host.life.borrow(), paused);
        assert_eq!(
            BuffLifecycle::tick(&host, f64::NAN),
            Err(host.invalid_delta())
        );
        host.update(|s| s.time_paused = false);
        BuffLifecycle::tick(&host, 0.25)?;
        BuffLifecycle::tick(&host, f64::NAN)?;
        assert_eq!(
            host.life.borrow().finish_reason,
            Some(BuffFinishReason::Lifetime)
        );
        assert_eq!(
            *host.events.borrow(),
            [
                "paused",
                "tick",
                "finish",
                "end",
                "children",
                "remove",
                "stacking",
                "unregister",
                "finished",
            ]
        );
        Ok(())
    }

    #[test]
    fn growth_and_consumption_preserve_event_order() -> TestResult {
        let host = Host::default();
        host.update(|s| {
            s.timed_growth_period = Some(0.25);
            s.timed_growth_remaining = 0.25;
        });
        BuffLifecycle::tick(&host, 0.875)?;
        assert_eq!(host.life.borrow().enhance_count, 3.0);
        assert_eq!(host.life.borrow().timed_growth_remaining, 0.25);
        assert!(!BuffLifecycle::decrease_enhancements(&host, 0.0)?);
        assert!(BuffLifecycle::decrease_enhancements(&host, 1.25)?);
        host.update(|s| s.finishable = false);
        assert!(!BuffLifecycle::decrease_enhancements(&host, 1.75)?);
        assert_eq!(host.life.borrow().enhance_count, 1.75);
        assert_eq!(
            *host.events.borrow(),
            [
                "changed",
                "attributes",
                "changed",
                "attributes",
                "changed",
                "attributes",
                "decreased",
                "notify",
                "extend",
            ]
        );
        Ok(())
    }

    #[test]
    fn trigger_callback_can_stop_catchup_and_change_lifetime() -> TestResult {
        let host = Host {
            on_trigger: Some(|h| {
                assert_eq!(h.timer.borrow().remaining_count, -2.0);
                assert_eq!(h.timer.borrow().remaining_seconds, 0.125);
                h.update(|s| {
                    s.enabled = false;
                    s.refresh_duration(Some(2.0));
                });
            }),
            ..Host::default()
        };
        host.update(|s| {
            s.enabled = true;
            s.remaining_duration = Some(0.5);
        });
        host.timer.replace(BuffTrigger {
            interval_seconds: Some(0.25),
            remaining_seconds: 0.25,
            remaining_count: -1.0,
        });
        BuffLifecycle::tick(&host, 0.875)?;
        assert_eq!(host.life.borrow().remaining_duration, Some(1.125));
        assert_eq!(*host.events.borrow(), ["trigger", "tick"]);
        Ok(())
    }
}
