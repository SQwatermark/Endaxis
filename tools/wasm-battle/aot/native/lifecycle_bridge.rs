//! 生命周期算法同时接受编译期绑定的 CombatBuff 和独立函数传入的动作对象。
use super::battle::lifecycle::*;
use super::generated::fields;
use super::state_fields::Field;
use super::{Data, Heap, R, V};

struct Host<'a> {
    heap: &'a Heap,
    state: V,
    receiver: V,
}

impl<'a> Host<'a> {
    fn lifecycle(heap: &'a Heap, state: V, receiver: V) -> Result<Self, V> {
        if !state.is_ref() || !heap.read(state, |d| matches!(d, Data::Lifecycle(_))) {
            return Err(heap.error("Expected Buff lifecycle state"));
        }
        Ok(Self {
            heap,
            state,
            receiver,
        })
    }

    fn action(&self, read: impl FnOnce(&Heap, V) -> R) -> Result<(), V> {
        let method = read(self.heap, self.receiver)?;
        self.heap.call(method, self.receiver, &[]).map(drop)
    }

    fn predicate(&self, read: impl FnOnce(&Heap, V) -> R) -> Result<bool, V> {
        let method = read(self.heap, self.receiver)?;
        self.heap
            .call(method, self.receiver, &[])
            .map(|v| self.heap.truth(v))
    }

    fn optional_tick(&self, read: impl FnOnce(&Heap, V) -> R, elapsed: f64) -> Result<(), V> {
        let method = read(self.heap, self.receiver)?;
        if !method.is_nullish() {
            self.heap.call(method, self.receiver, &[V::num(elapsed)])?;
        }
        Ok(())
    }
}

impl BuffLifecycleHost for Host<'_> {
    type Error = V;

    fn update<T>(&self, f: impl FnOnce(&mut BuffLifecycle) -> T) -> T {
        self.heap.write(self.state, |data| {
            let Data::Lifecycle(state) = data else {
                unreachable!()
            };
            f(state)
        })
    }
}

impl BuffEnhanceHost for Host<'_> {
    fn changed(&self) -> Result<(), V> {
        self.action(fields::changed)
    }

    fn refresh_attributes(&self) -> Result<(), V> {
        self.action(fields::refresh_attributes)
    }
}

impl BuffDecreaseHost for Host<'_> {
    fn finish(&self) -> Result<bool, V> {
        self.predicate(fields::finish)
    }

    fn refresh_stacking(&self) -> Result<(), V> {
        self.action(fields::refresh_stacking)
    }

    fn notify(&self) -> Result<(), V> {
        self.action(fields::notify)
    }
}

impl BuffFinishHost for Host<'_> {
    fn add_extend_tags(&self) -> Result<(), V> {
        self.action(fields::add_extend_tags)
    }

    fn finish_action(&self) -> Result<(), V> {
        self.action(fields::finish_action)
    }

    fn end_during_enable(&self) -> Result<(), V> {
        self.action(fields::end_during_enable)
    }

    fn finish_children(&self) -> Result<(), V> {
        self.action(fields::finish_children)
    }

    fn remove_extend_tags(&self) -> Result<(), V> {
        self.action(fields::remove_extend_tags)
    }

    fn refresh_stacking(&self) -> Result<(), V> {
        self.action(fields::refresh_stacking)
    }

    fn unregister_modifiers(&self) -> Result<(), V> {
        self.action(fields::unregister_modifiers)
    }

    fn notify_finished(&self) -> Result<(), V> {
        self.action(fields::notify_finished)
    }
}

impl BuffTickHost for Host<'_> {
    fn invalid_delta(&self) -> V {
        self.heap.error("buff delta time must be finite")
    }

    fn trigger(&self, elapsed: f64) -> Result<(), V> {
        self.optional_tick(fields::trigger, elapsed)
    }

    fn tick_during_enable(&self, elapsed: f64) -> Result<(), V> {
        self.optional_tick(fields::tick_during_enable, elapsed)
    }

    fn can_timed_grow(&self) -> Result<bool, V> {
        self.predicate(fields::can_timed_grow)
    }

    fn grow_timed(&self) -> Result<bool, V> {
        self.predicate(fields::grow_timed)
    }

    fn finish_lifetime(&self) -> Result<(), V> {
        self.action(fields::finish_lifetime)
    }
}

impl BuffTriggerHost for Host<'_> {
    type Error = V;

    fn update_trigger<T>(&self, f: impl FnOnce(&mut BuffTrigger) -> T) -> T {
        self.heap.write(self.state, |data| {
            let Data::Trigger(state) = data else {
                unreachable!()
            };
            f(state)
        })
    }

    fn is_enabled(&self) -> Result<bool, V> {
        self.predicate(fields::is_enabled)
    }

    fn trigger(&self) -> Result<(), V> {
        self.action(fields::trigger)
    }
}

pub(super) fn refresh_buff_duration(h: &Heap, state: V, incoming: V) -> R {
    let duration =
        Option::<f64>::decode(incoming).ok_or_else(|| h.error("Invalid Buff duration"))?;
    Host::lifecycle(h, state, V::U)?.update(|s| s.refresh_duration(duration));
    Ok(V::U)
}

pub(super) fn extend_buff_duration(h: &Heap, state: V, incoming: V) -> R {
    let duration =
        Option::<f64>::decode(incoming).ok_or_else(|| h.error("Invalid Buff duration"))?;
    Host::lifecycle(h, state, V::U)?.update(|s| s.extend_duration(duration));
    Ok(V::U)
}

pub(super) fn set_finite_buff_duration(h: &Heap, state: V, duration: V) -> R {
    let duration = h.num(duration);
    Host::lifecycle(h, state, V::U)?.update(|s| s.set_finite_duration(duration));
    Ok(V::U)
}

pub(super) fn enhance_buff_lifecycle(h: &Heap, state: V, host: V) -> R {
    enhance(h, &Host::lifecycle(h, state, host)?)
}

pub(super) fn decrease_buff_enhancements(h: &Heap, state: V, count: V, host: V) -> R {
    decrease(h, &Host::lifecycle(h, state, host)?, count)
}

pub(super) fn finish_buff_lifecycle(h: &Heap, state: V, reason: V, host: V) -> R {
    finish(h, &Host::lifecycle(h, state, host)?, reason)
}

pub(super) fn enhance(_h: &Heap, host: &impl BuffEnhanceHost<Error = V>) -> R {
    BuffLifecycle::enhance(host)?;
    Ok(V::U)
}

pub(super) fn decrease(h: &Heap, host: &impl BuffDecreaseHost<Error = V>, count: V) -> R {
    BuffLifecycle::decrease_enhancements(host, h.num(count)).map(V::bool)
}

pub(super) fn finish(h: &Heap, host: &impl BuffFinishHost<Error = V>, reason: V) -> R {
    let reason =
        BuffFinishReason::decode(reason).ok_or_else(|| h.error("Invalid Buff finish reason"))?;
    BuffLifecycle::finish(host, reason).map(V::bool)
}

pub(super) fn tick_buff_lifecycle(h: &Heap, state: V, delta: V, host: V) -> R {
    BuffLifecycle::tick(&Host::lifecycle(h, state, host)?, h.num(delta))?;
    Ok(V::U)
}

pub(super) fn advance_buff_triggers(h: &Heap, state: V, delta_time: V, host: V) -> R {
    if !state.is_ref() || !h.read(state, |d| matches!(d, Data::Trigger(_))) {
        return Err(h.error("Expected Buff trigger state"));
    }
    let adapter = Host {
        heap: h,
        state,
        receiver: host,
    };
    BuffTrigger::advance(&adapter, h.num(delta_time))?;
    Ok(V::U)
}
