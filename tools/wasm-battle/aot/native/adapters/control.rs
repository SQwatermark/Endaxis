//! 控制状态和能力系统共用 TS 的 Map、数组和实例。回调前释放堆借用，
//! 将可重入的查询留到实际使用时再读。
use super::{
    control_ports::{self as port, call, keys as k, read, write},
    control_records as record, Heap, R, V,
};
use crate::battle::{control as domain, frame};
pub(crate) use slots::advance_seconds as advance_slots;
pub(crate) use windows::advance_seconds as advance_windows;

fn frames(h: &Heap, value: V, message: &str) -> Result<f64, V> {
    if value.is_num() && value.number().is_finite() && value.number() >= 0. {
        Ok(value.number())
    } else {
        let error = h.error(message);
        h.define(error, k::NAME, k::RANGE_ERROR);
        Err(error)
    }
}

fn report(h: &Heap, receipt: V, clock: V, event: V, source: V, data: V) -> R {
    let method = call::record(h, receipt)?;
    let frame = read::frame(h, clock)?;
    let time = read::time(h, clock)?;
    let entry = if source == V::U {
        h.record(record::LOCK_RECEIPT, &[frame, time, event, data])
    } else {
        h.record(record::RECEIPT, &[frame, time, event, source, data])
    };
    method.invoke(h, receipt, &[entry])
}

pub(crate) mod slots {
    use super::*;
    use port::ability_skill_slots as slot;

    pub(crate) fn key_for_skill(h: &Heap, owner: V, skill: V) -> R {
        Ok(h.map_value(h.fixed(owner, slot::KEY_BY_SKILL), skill))
    }

    pub(crate) fn require(h: &Heap, owner: V, key: V) -> R {
        let groups = read::skill_slot_groups(h, h.fixed(owner, slot::STATE))?;
        let group = h.map_value(groups, key);
        if !h.truth(group) {
            return Err(h.error(&format!(
                "unknown ability skill slot group '{}'",
                h.string(key)
            )));
        }
        Ok(group)
    }

    pub(crate) fn resolve(h: &Heap, owner: V, skill: V) -> R {
        let key = key_for_skill(h, owner, skill)?;
        if key == V::U {
            return Ok(skill);
        }
        let group = require(h, owner, key)?;
        let current = read::current_skill_key(h, group)?;
        if current != read::base_skill_key(h, group)?
            && h.map_value(read::stable_input_skill_keys(h, group)?, skill) != V::U
        {
            Ok(current)
        } else {
            Ok(skill)
        }
    }

    pub(crate) fn finish(h: &Heap, owner: V, key: V, registration: V) -> R {
        let active = read::skill_slot_replacements(h, h.fixed(owner, slot::STATE))?;
        let item = h.map_value(active, key);
        if item == V::U || !h.eq(read::registration_id(h, item)?, registration) {
            return Ok(V::U);
        }
        // 先解绑再 change。换槽引发的新登记不能被旧动作撤销。
        h.table_call(active, "delete", &[key])?;
        slot::change(
            h,
            owner,
            &[
                key,
                read::reverted_skill_key(h, item)?,
                read::inherit_origin_skill_cooldown_progress(h, item)?,
                V::U,
                V::T,
            ],
        )?;
        Ok(V::U)
    }

    pub(crate) fn advance_seconds(h: &Heap, owner: V, seconds: f64) -> R {
        let active = read::skill_slot_replacements(h, h.fixed(owner, slot::STATE))?;
        if h.collection_len(active) == 0 {
            return Ok(V::U);
        }
        // 反向遍历进入本帧时的登记。撤回时按登记号重查，跳过重入期间已被替换的项。
        for (key, item) in h.collection_entries(active).into_iter().rev() {
            let remaining = read::remaining_seconds(h, item)?;
            if remaining == V::U {
                continue;
            }
            if let Some((next, expired)) = domain::advance_replacement(h.num(remaining), seconds) {
                write::remaining_seconds(h, item, V::num(next))?;
                if expired {
                    finish(h, owner, key, read::registration_id(h, item)?)?;
                }
            }
        }
        Ok(V::U)
    }

    pub(crate) fn advance(h: &Heap, owner: V, delta: V) -> R {
        advance_seconds(h, owner, h.num(delta))
    }
}

pub(crate) mod windows {
    use super::*;
    use domain::{ComboOrder, RingQte};
    use port::combo_window_runtime as combo;

    fn state(h: &Heap, owner: V) -> V {
        h.fixed(owner, combo::RUNTIME_STATE)
    }

    fn receipt(h: &Heap, owner: V, event: V, source: V, data: V) -> R {
        report(
            h,
            h.fixed(owner, combo::RECEIPT),
            h.fixed(owner, combo::CLOCK),
            event,
            source,
            data,
        )
    }

    fn last(h: &Heap, record: V) -> R {
        if record.is_nullish() {
            return Ok(V::U);
        }
        let array = read::candidates(h, record)?;
        Ok(h.collection_len(array)
            .checked_sub(1)
            .map_or(V::U, |i| h.array_get(array, i)))
    }

    pub(crate) fn has_pending(h: &Heap, owner: V, operator: V) -> R {
        let record = h.map_value(read::records(h, state(h, owner))?, operator);
        Ok(V::bool(
            !record.is_nullish() && h.collection_len(read::candidates(h, record)?) > 0,
        ))
    }

    fn visit_records(h: &Heap, owner: V, mut visit: impl FnMut(V, ComboOrder)) -> Result<(), V> {
        let runtime = state(h, owner);
        let locks = read::locks(h, runtime)?;
        let order = h.fixed(owner, combo::OPERATOR_ORDER);
        let mut cursor = h.local_iter(read::records(h, runtime)?)?;
        while let Some((_, item)) = h.local_pair(&mut cursor)? {
            if h.collection_len(read::candidates(h, item)?) == 0 {
                continue;
            }
            let activation = h.num(read::activation_sequence(h, item)?);
            let mut locks_before = 0;
            let mut queued = h.local_iter(locks)?;
            while let Some((sequence, _)) = h.local_pair(&mut queued)? {
                if activation > h.num(sequence) {
                    locks_before += 1;
                }
            }
            let rank = h.map_value(order, read::operator_id(h, item)?);
            visit(
                item,
                ComboOrder {
                    locks_before,
                    opened: h.num(read::opened_frame(h, item)?),
                    operator_order: if rank.is_nullish() {
                        9_007_199_254_740_991.
                    } else {
                        h.num(rank)
                    },
                    activation,
                },
            );
        }
        Ok(())
    }

    fn ordered(h: &Heap, owner: V) -> Result<Vec<(V, ComboOrder)>, V> {
        let mut list = Vec::new();
        visit_records(h, owner, |item, key| list.push((item, key)))?;
        list.sort_by(|a, b| a.1.compare(b.1));
        Ok(list)
    }

    fn head(h: &Heap, owner: V) -> Result<Option<(V, ComboOrder)>, V> {
        let mut first: Option<(V, ComboOrder)> = None;
        visit_records(h, owner, |item, key| {
            if first.map_or(true, |(_, old)| key.compare(old).is_lt()) {
                first = Some((item, key));
            }
        })?;
        Ok(first)
    }

    pub(crate) fn ordered_records(h: &Heap, owner: V) -> R {
        Ok(h.array(
            ordered(h, owner)?
                .into_iter()
                .map(|(item, _)| item)
                .collect(),
        ))
    }

    pub(crate) fn first(h: &Heap, owner: V) -> R {
        match head(h, owner)? {
            Some((item, _)) => last(h, item),
            None => Ok(V::U),
        }
    }

    pub(crate) fn pending(h: &Heap, owner: V) -> R {
        let mut pending = Vec::new();
        for (record, _) in ordered(h, owner)? {
            let array = read::candidates(h, record)?;
            for i in 0..h.collection_len(array) {
                pending.push(h.array_get(array, i));
            }
        }
        Ok(h.array(pending))
    }

    pub(crate) fn is_locked(h: &Heap, owner: V) -> R {
        if h.collection_len(read::locks(h, state(h, owner))?) == 0 {
            return Ok(V::F);
        }
        Ok(V::bool(
            head(h, owner)?.map_or(true, |(_, key)| key.locks_before > 0),
        ))
    }

    fn ring(h: &Heap, item: V) -> Result<RingQte, V> {
        Ok(RingQte {
            start_remaining: h.num(read::start_remaining_frames(h, item)?),
            early: h.num(read::early_duration_frames(h, item)?),
            duration: h.num(read::active_duration_frames(h, item)?),
        })
    }

    pub(crate) fn is_perfect(h: &Heap, _owner: V, item: V, remaining: V) -> R {
        Ok(V::bool(ring(h, item)?.active(h.num(remaining))))
    }

    fn hints(h: &Heap, runtime: V) -> Result<Option<Vec<V>>, V> {
        let qtes = read::ring_qtes(h, runtime)?;
        if h.collection_len(qtes) == 0 {
            return Ok(None);
        }
        let mut latest = Vec::new();
        let mut cursor = h.local_iter(qtes)?;
        while let Some((_, qte)) = h.local_pair(&mut cursor)? {
            if read::listening(h, qte)? == V::T {
                domain::latest_hint(
                    &mut latest,
                    read::operator_id(h, qte)?,
                    h.num(read::sequence(h, qte)?),
                    qte,
                );
            }
        }
        let records = read::records(h, runtime)?;
        let mut active = Vec::new();
        for (operator, _, qte) in latest {
            let candidate = last(h, h.map_value(records, operator))?;
            if candidate != V::U
                && ring(h, qte)?.active(h.num(read::remaining_frames(h, candidate)?))
            {
                active.push(operator);
            }
        }
        Ok(Some(active))
    }

    pub(crate) fn perfect_operators(h: &Heap, owner: V) -> R {
        let Some(active) = hints(h, state(h, owner))? else {
            return Ok(V::U);
        };
        let set = h.collection_new("Set", &[])?;
        for operator in active {
            h.table_call(set, "add", &[operator])?;
        }
        Ok(set)
    }

    fn publish_changes(h: &Heap, owner: V, before: &[V]) -> R {
        let after = hints(h, state(h, owner))?;
        for (id, active) in domain::changed_hints(before, after.as_deref().unwrap_or_default()) {
            let data = h.object(&[(k::ACTIVE, V::bool(active))]);
            receipt(h, owner, k::COMBO_RING_QTE_ACTIVE_CHANGED, id, data)?;
        }
        Ok(V::U)
    }

    pub(crate) fn record_perfect_changes(h: &Heap, owner: V, previous: V) -> R {
        let before = if previous == V::U {
            Vec::new()
        } else {
            h.items(previous)?
        };
        publish_changes(h, owner, &before)
    }

    fn tick_record(h: &Heap, owner: V, record: V, paused: V, delta: f64) -> R {
        let candidates = read::candidates(h, record)?;
        let len = h.collection_len(candidates);
        if len == 0 || h.map_value(paused, read::operator_id(h, record)?) != V::U {
            return Ok(V::U);
        }
        let mut expired = Vec::new();
        for i in 0..len {
            let candidate = h.array_get(candidates, i);
            let next = h.num(read::remaining_frames(h, candidate)?) - delta;
            write::remaining_frames(h, candidate, V::num(next))?;
            // 剩余时间恰好为零时仍可消费。
            if next < 0. {
                expired.push((candidate, read::sequence(h, candidate)?));
            }
        }
        if expired.is_empty() {
            return Ok(V::U);
        }
        // 保留 candidates 本身。嵌套施放和当前回执可能持有同一个数组。
        let mut kept = 0;
        for i in 0..len {
            let candidate = h.array_get(candidates, i);
            let sequence = read::sequence(h, candidate)?;
            if !expired.iter().any(|(_, seq)| *seq == sequence) {
                if kept != i {
                    h.array_set(candidates, kept, candidate)?;
                }
                kept += 1;
            }
        }
        h.array_resize(candidates, kept)?;
        for (candidate, sequence) in expired {
            let data = h.record(
                record::EXPIRED,
                &[sequence, read::next_skill_key(h, candidate)?],
            );
            receipt(
                h,
                owner,
                k::COMBO_WINDOW_EXPIRED,
                read::operator_id(h, candidate)?,
                data,
            )?;
        }
        Ok(V::U)
    }

    pub(crate) fn advance_seconds(h: &Heap, owner: V, seconds: f64) -> R {
        let runtime = state(h, owner);
        if read::globally_paused(h, runtime)? == V::T {
            return Ok(V::U);
        }
        let delta = seconds * frame::FPS;
        let locks = read::locks(h, runtime)?;
        let mut cursor = h.local_iter(locks)?;
        // 锁按 Map 迭代顺序推进，不受干员暂停影响。
        while let Some((sequence, remaining)) = h.local_pair(&mut cursor)? {
            let next = h.num(remaining) - delta;
            if next < 0. {
                h.table_call(locks, "delete", &[sequence])?;
                let data = h.object(&[(k::LOCK_SEQUENCE, sequence)]);
                receipt(h, owner, k::COMBO_LOCK_EXPIRED, V::U, data)?;
            } else {
                h.table_call(locks, "set", &[sequence, V::num(next)])?;
            }
        }
        let previous = hints(h, runtime)?;
        let records = read::records(h, runtime)?;
        if h.collection_len(records) != 0 {
            // 队伍通常至多四人。先快照干员记录的引用，再逐条读取候选，保留回执重入的顺序。
            let mut members = [V::U; 4];
            let mut len = 0;
            let mut overflow = Vec::new();
            let mut cursor = h.local_iter(records)?;
            while let Some((_, item)) = h.local_pair(&mut cursor)? {
                if len < members.len() {
                    members[len] = item;
                    len += 1;
                } else {
                    overflow.push(item);
                }
            }
            let paused = read::paused_operators(h, runtime)?;
            for item in members[..len].iter().copied().chain(overflow) {
                tick_record(h, owner, item, paused, delta)?;
            }
        }
        publish_changes(h, owner, previous.as_deref().unwrap_or_default())
    }

    pub(crate) fn advance(h: &Heap, owner: V, delta: V) -> R {
        advance_seconds(h, owner, h.num(delta))
    }

    pub(crate) fn advance_frame(h: &Heap, owner: V) -> R {
        advance_seconds(h, owner, frame::INTERVAL)
    }
}

pub(crate) mod operators {
    use super::*;
    use domain::{SwitchHost, SwitchKind};
    use port::operator_control_runtime as control;

    fn state(h: &Heap, owner: V) -> V {
        h.fixed(owner, control::RUNTIME_STATE)
    }

    pub(crate) fn current_operator_id(h: &Heap, owner: V) -> R {
        let mut cursor = h.local_iter(state(h, owner))?;
        while let Some((id, active)) = h.local_pair(&mut cursor)? {
            if h.truth(active) {
                return Ok(id);
            }
        }
        Ok(V::U)
    }

    pub(crate) fn is_controlled(h: &Heap, owner: V, operator: V) -> R {
        Ok(V::bool(h.map_value(state(h, owner), operator) == V::T))
    }

    pub(crate) fn next_living_operator(h: &Heap, owner: V, order: V, alive: V) -> R {
        let len = h.collection_len(order);
        let controls = state(h, owner);
        let current = (0..len).find(|&i| h.map_value(controls, h.array_get(order, i)) == V::T);
        let previous = current.map_or(V::U, |i| h.array_get(order, i));
        let start = current.map_or(0, |i| i + 1);
        let alive = h.bind_callback(alive, V::U);
        for offset in 0..len {
            let next = h.array_get(order, (start + offset) % len);
            if next != previous && h.truth(alive.invoke(h, &[next])?) {
                return Ok(next);
            }
        }
        Ok(V::U)
    }

    struct Input<'a> {
        h: &'a Heap,
        state: V,
        options: V,
        kind: V,
        input: V,
    }

    impl SwitchHost<V> for Input<'_> {
        type Error = V;
        fn presenting(&self) -> Result<bool, V> {
            let h = self.h;
            let method = call::is_in_presentation(h, self.options)?;
            Ok(!method.is_nullish() && h.truth(method.invoke(h, self.options, &[])?))
        }

        fn blocked_by_presentation(&self, id: V) -> Result<(), V> {
            let h = self.h;
            let data = h.object(&[(k::SWITCH_KIND, self.kind)]);
            report(
                h,
                read::receipt(h, self.options)?,
                read::clock(h, self.options)?,
                k::CONTROL_INPUT_BLOCKED_BY_PRESENTATION,
                id,
                data,
            )?;
            Ok(())
        }

        fn blocked_by_tag(&self, id: V, controlled: bool, entering: V) -> Result<bool, V> {
            let h = self.h;
            let method = call::control_switch_blocker(h, self.options)?;
            if method.is_nullish() {
                return Ok(false);
            }
            let blocker = method.invoke(h, self.options, &[id, V::bool(controlled)])?;
            if blocker == V::U {
                return Ok(false);
            }
            if self.kind == k::RECORDED {
                return Ok(true);
            }
            let clock = read::clock(h, self.options)?;
            let data = h.object(&[(k::BLOCKER, blocker), (k::SWITCH_KIND, self.kind)]);
            if self.input != V::U {
                let cast = read::cast_id(h, self.input)?;
                if cast != V::U {
                    h.define(data, k::CAST_ID, cast);
                }
                let skill = read::skill_id(h, self.input)?;
                if skill != V::U {
                    h.define(data, k::SKILL_ID, skill);
                }
            }
            let receipt = read::receipt(h, self.options)?;
            let entry = h.object(&[
                (k::FRAME, read::frame(h, clock)?),
                (k::TIME, read::time(h, clock)?),
                (k::EVENT, k::CONTROL_SWITCH_BLOCKED_BY_TAG),
                (k::SOURCE_ID, entering),
                (k::TARGET_ID, id),
                (k::DATA, data),
            ]);
            call::record(h, receipt)?.invoke(h, receipt, &[entry])?;
            Ok(true)
        }

        fn switching(&self, leaving: V, entering: V) -> Result<(), V> {
            let method = call::switching(self.h, self.options)?;
            if !method.is_nullish() {
                method.invoke(self.h, self.options, &[leaving, entering])?;
            }
            Ok(())
        }

        fn set_control(&self, id: V, controlled: bool) -> Result<(), V> {
            self.h
                .table_call(self.state, "set", &[id, V::bool(controlled)])?;
            Ok(())
        }

        fn changed(&self, id: V, controlled: bool) -> Result<(), V> {
            let method = call::control_changed(self.h, self.options)?;
            if !method.is_nullish() {
                method.invoke(self.h, self.options, &[id, V::bool(controlled)])?;
            }
            Ok(())
        }

        fn emit(&self, id: V, controlled: bool) -> Result<(), V> {
            let h = self.h;
            let method = call::emit(h, self.options)?;
            if !method.is_nullish() {
                let event = if controlled {
                    k::OWNER_SWITCH_TO_CENTER
                } else {
                    k::OWNER_SWITCH_TO_GUARD
                };
                method.invoke(
                    h,
                    self.options,
                    &[id, event, h.record(record::TARGET, &[id, id])],
                )?;
            }
            Ok(())
        }
    }

    fn update(h: &Heap, owner: V, input: V, mut read_control: impl FnMut(V) -> R) -> R {
        let controls = state(h, owner);
        let mut cursor = h.local_iter(controls)?;
        let mut changes = Vec::new();
        while let Some((id, previous)) = h.local_pair(&mut cursor)? {
            let value = read_control(id)?;
            if value != previous {
                changes.push((id, value == V::T));
            }
        }
        let kind = if input == V::U {
            k::MANUAL
        } else {
            read::kind(h, input)?
        };
        let host = Input {
            h,
            state: controls,
            options: h.fixed(owner, control::OPTIONS),
            kind,
            input,
        };
        let source = match kind {
            k::MANUAL => SwitchKind::Manual,
            k::SKILL => SwitchKind::Skill,
            k::AUTOMATIC => SwitchKind::Automatic,
            k::RECORDED => SwitchKind::Recorded,
            _ => return Err(h.error("unknown operator control switch kind")),
        };
        domain::apply_control(&host, source, &changes).map(V::bool)
    }

    pub(crate) fn apply(h: &Heap, owner: V, callback: V, input: V) -> R {
        let read = h.bind_callback(callback, V::U);
        update(h, owner, input, |id| read.invoke(h, &[id]))
    }

    pub(crate) fn select(h: &Heap, owner: V, operator: V, input: V) -> R {
        if operator != V::NULL && h.map_value(state(h, owner), operator) == V::U {
            return Err(h.error(&format!(
                "unknown controlled operator '{}'",
                h.string(operator)
            )));
        }
        update(h, owner, input, |id| Ok(V::bool(id == operator)))
    }

    pub(crate) fn apply_input(h: &Heap, owner: V, operator: V) -> R {
        if operator != V::U {
            select(h, owner, operator, V::U)?;
        }
        Ok(V::U)
    }

    pub(crate) fn advance_frame(h: &Heap, owner: V, operator: V) -> R {
        let options = h.fixed(owner, control::OPTIONS);
        if read::configuration(h, options)? != V::U {
            return apply_input(h, owner, operator);
        }
        if read::read_control(h, options)? != V::U {
            update(h, owner, V::U, |id| {
                let method = call::read_control(h, options)?;
                let frame = read::frame(h, read::clock(h, options)?)?;
                method.invoke(h, options, &[id, frame])
            })?;
        }
        Ok(V::U)
    }
}

pub(crate) mod dash {
    use super::*;
    use domain::{DashTiming, MultiDash};
    use port::player_multi_dash_runtime as player;

    fn state(h: &Heap, owner: V) -> V {
        h.fixed(owner, player::RUNTIME_STATE)
    }

    fn read_dash(h: &Heap, owner: V) -> Result<MultiDash, V> {
        let runtime = state(h, owner);
        let elapsed = read::frames_since_last_dash(h, runtime)?;
        Ok(MultiDash {
            since_last: (elapsed != V::NULL).then(|| h.num(elapsed)),
            count: h.num(read::count(h, runtime)?),
        })
    }

    fn timing(h: &Heap, owner: V) -> Result<DashTiming, V> {
        let timing = h.fixed(owner, player::TIMING);
        if timing.is_nullish() {
            return Ok(DashTiming {
                input_cooldown: 0.,
                second_interval: 0.,
            });
        }
        let value = |v: V| if v.is_nullish() { 0. } else { h.num(v) };
        Ok(DashTiming {
            input_cooldown: value(read::dash_input_cooldown_frames(h, timing)?),
            second_interval: value(read::dash_second_dash_interval_frames(h, timing)?),
        })
    }

    pub(crate) fn input_boundary(h: &Heap, owner: V) -> R {
        Ok(V::num(timing(h, owner)?.input_boundary()))
    }

    pub(crate) fn second_dash_boundary(h: &Heap, owner: V) -> R {
        Ok(V::num(timing(h, owner)?.second_boundary()))
    }

    pub(crate) fn record_dash(h: &Heap, owner: V) -> R {
        let runtime = state(h, owner);
        let count = read_dash(h, owner)?.next_count(timing(h, owner)?);
        write::count(h, runtime, V::num(count))?;
        write::frames_since_last_dash(h, runtime, V::num(0.))?;
        Ok(V::U)
    }

    pub(crate) fn advance_frame(h: &Heap, owner: V, delta: V) -> R {
        let frames = frames(
            h,
            delta,
            "multi-dash globalDeltaFrames must be non-negative",
        )?;
        let runtime = state(h, owner);
        let elapsed = read::frames_since_last_dash(h, runtime)?;
        if elapsed != V::NULL {
            write::frames_since_last_dash(h, runtime, V::num(h.num(elapsed) + frames))?;
        }
        Ok(V::U)
    }

    pub(crate) fn inspect(h: &Heap, owner: V, limit: V) -> R {
        let limit = if limit.is_nullish() {
            record::default_dash_limit(h)
        } else {
            limit
        };
        let current = read_dash(h, owner)?;
        let result = current.inspect(timing(h, owner)?, h.num(limit));
        let known = h.fixed(owner, player::TIMING) != V::U;
        let flag = |value| if known { V::bool(value) } else { V::NULL };
        Ok(h.record(
            record::DASH,
            &[
                flag(!result.too_early && !result.limit_reached),
                flag(result.too_early),
                flag(result.limit_reached),
                V::num(current.count),
                limit,
            ],
        ))
    }
}

pub(crate) mod center {
    use super::*;
    use domain::CenterWindows;
    use port::operator_center_state_runtime as center;

    fn state(h: &Heap, owner: V) -> V {
        h.fixed(owner, center::RUNTIME_STATE)
    }

    fn windows(h: &Heap, runtime: V) -> Result<CenterWindows, V> {
        Ok(CenterWindows {
            block_attack: h.num(read::attack_block_remaining_frames(h, runtime)?),
            allow_attack: h.num(read::attack_allow_remaining_frames(h, runtime)?),
            block_dash: h.num(read::perfect_dodge_dash_block_remaining_frames(h, runtime)?),
        })
    }

    pub(crate) fn advance_frame(h: &Heap, owner: V, delta: V) -> R {
        let delta = frames(h, delta, "center deltaFrames must be non-negative")?;
        let runtime = state(h, owner);
        let previous = windows(h, runtime)?;
        let next = previous.advance(delta);
        // 三个窗口都按干员本地倍率计时。最常见的是窗口已归零，跳过重复写入。
        if previous.block_attack.to_bits() != next.block_attack.to_bits() {
            write::attack_block_remaining_frames(h, runtime, V::num(next.block_attack))?;
        }
        if previous.allow_attack.to_bits() != next.allow_attack.to_bits() {
            write::attack_allow_remaining_frames(h, runtime, V::num(next.allow_attack))?;
        }
        if previous.block_dash.to_bits() != next.block_dash.to_bits() {
            write::perfect_dodge_dash_block_remaining_frames(h, runtime, V::num(next.block_dash))?;
        }
        Ok(V::U)
    }

    pub(crate) fn inspect(h: &Heap, owner: V) -> R {
        let runtime = state(h, owner);
        let known = read::dash_timing_known(h, runtime)? == V::T;
        let mode = read::state(h, runtime)?;
        let active = known
            && (mode == k::DASH
                || (mode == k::SKILL && read::perfect_dodge_active(h, runtime)? == V::T));
        let current = windows(h, runtime)?;
        let available = |known, remaining| {
            if known {
                V::bool(remaining == 0.)
            } else {
                V::NULL
            }
        };
        Ok(h.record(
            record::CENTER,
            &[
                available(active, current.block_attack),
                available(active, current.allow_attack),
                available(known, current.block_dash),
            ],
        ))
    }

    pub(crate) fn on_post_skill_cast_resolved(h: &Heap, owner: V) -> R {
        let runtime = state(h, owner);
        let dodge = read::pending_perfect_dodge_id(h, runtime)?;
        if dodge == V::NULL {
            return Ok(V::U);
        }
        write::pending_perfect_dodge_id(h, runtime, V::NULL)?;
        let data = h.object(&[(k::REASON, k::NATIVE_SKILL_NOT_STARTED)]);
        let fact = h.object(&[
            (k::EVENT, k::PERFECT_DODGE_DECLARATION_REJECTED),
            (k::DATA, data),
        ]);
        center::record_dodge(h, owner, &[dodge, fact])?;
        Ok(V::U)
    }

    pub(crate) fn can_declare_perfect_dodge_success(h: &Heap, owner: V, dash: V) -> R {
        let runtime = state(h, owner);
        Ok(V::bool(
            read::state(h, runtime)? == k::DASH
                && read::dash_id(h, runtime)? == dash
                && !h.truth(read::perfect_dodge_consumed(h, runtime)?),
        ))
    }

    pub(crate) fn leave_dash(h: &Heap, owner: V) -> R {
        let runtime = state(h, owner);
        if read::state(h, runtime)? != k::DASH {
            return Ok(V::U);
        }
        let dash = read::dash_id(h, runtime)?;
        if dash != V::NULL {
            let options = h.fixed(owner, center::OPTIONS);
            let references = read::dash_buff_references(h, runtime)?;
            call::clear_dash_buffs(h, options)?.invoke(h, options, &[references, dash])?;
        }
        h.array_resize(read::dash_buff_references(h, runtime)?, 0)?;
        write::state(h, runtime, k::FREE)?;
        write::dash_id(h, runtime, V::NULL)?;
        Ok(V::U)
    }

    pub(crate) fn on_skill_changed(h: &Heap, owner: V, skill: V) -> R {
        let runtime = state(h, owner);
        let mode = if skill == V::NULL {
            if read::state(h, runtime)? == k::DASH {
                return Ok(V::U);
            }
            k::FREE
        } else {
            let pending = read::pending_perfect_dodge_id(h, runtime)?;
            let dash = if pending.is_nullish() {
                read::dash_id(h, runtime)?
            } else {
                pending
            };
            if skill == k::DODGE
                && dash != V::NULL
                && h.truth(center::enter_perfect_dodge_skill(h, owner, &[dash])?)
            {
                return Ok(V::U);
            }
            leave_dash(h, owner)?;
            if skill == k::ATTACK {
                k::ATTACK
            } else {
                k::SKILL
            }
        };
        write::state(h, runtime, mode)?;
        write::perfect_dodge_active(h, runtime, V::F)?;
        write::dash_id(h, runtime, V::NULL)?;
        Ok(V::U)
    }

    pub(crate) fn should_leave_dash_for_free(h: &Heap, owner: V, facts: V) -> R {
        if read::state(h, state(h, owner))? != k::DASH {
            return Ok(V::F);
        }
        if h.truth(read::has_move_command(h, facts)?)
            || h.truth(read::shared_exit_condition(h, facts)?)
        {
            return Ok(V::T);
        }
        Ok(V::bool(
            !h.truth(read::movement_mode_is_dash(h, facts)?)
                && !h.truth(read::movement_blocks_free_transition(h, facts)?),
        ))
    }
}

pub(crate) mod dodge {
    use super::*;
    use port::dodge_input_runtime as input_runtime;

    pub(crate) fn apply_inputs(h: &Heap, owner: V, state: V, inputs: V) -> R {
        if inputs.is_nullish() || h.collection_len(inputs) == 0 {
            return Ok(V::U);
        }
        // 同帧先处理全部闪避，再声明极限闪避。声明回调允许重入。
        for kind in [k::DASH, k::PERFECT_DODGE_SUCCESS] {
            let mut i = 0;
            while i < h.collection_len(inputs) {
                let input = h.array_get(inputs, i);
                if read::kind(h, input)? == kind {
                    apply_input(h, owner, state, input)?;
                }
                i += 1;
            }
        }
        Ok(V::U)
    }

    pub(crate) fn apply_input(h: &Heap, owner: V, state: V, input: V) -> R {
        if read::kind(h, input)? == k::DASH {
            return apply_dash(h, owner, state, input, V::U);
        }
        let options = h.fixed(owner, input_runtime::OPTIONS);
        let declared = read::declared_success_ids(h, state)?;
        let id = read::dodge_id(h, input)?;
        if h.map_value(declared, id) != V::U {
            return Err(h.error(&format!(
                "duplicate perfectDodgeSuccess input '{}'",
                h.string(id)
            )));
        }
        h.table_call(declared, "add", &[id])?;
        call::declare_perfect_dodge_success(h, options)?.invoke(h, options, &[input])?;
        Ok(V::U)
    }

    pub(crate) fn apply_dash(h: &Heap, owner: V, state: V, input: V, index: V) -> R {
        let options = h.fixed(owner, input_runtime::OPTIONS);
        let id = read::dodge_id(h, input)?;
        if h.map_value(read::executed_dash_ids(h, state)?, id) != V::U {
            return Err(h.error(&format!("duplicate dash input '{}'", h.string(id))));
        }
        if h.truth(call::execute_dash(h, options)?.invoke(h, options, &[input, index])?) {
            h.table_call(
                read::executed_dash_ids(h, state)?,
                "add",
                &[read::dodge_id(h, input)?],
            )?;
        }
        Ok(V::U)
    }
}
