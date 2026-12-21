//! 固定排程、持久连续组与临时接续共用同一轮候选收集。进度只写入原有输入状态。
use super::{skill_inputs_ports as port, *};
use crate::battle::schedule::{group_transition, Candidate, Source, Transition};
use port::{call, combat_input_runtime as queue, keys as k, read, write};

type Ready = Candidate<V, V>;

fn cursor(h: &Heap, state: V) -> Result<usize, V> {
    Ok(h.num(read::next_index(h, state)?) as usize)
}

fn continuation(h: &Heap, owner: V) -> R {
    read::continuation(h, h.fixed(owner, queue::RUNTIME_STATE))
}

pub(super) fn pending(h: &Heap, owner: V) -> Result<bool, V> {
    if h.collection_len(h.fixed(owner, queue::ACTIVE_GROUPS)) > 0 {
        return Ok(true);
    }
    let state = continuation(h, owner)?;
    Ok(read::previous(h, state)? != V::NULL
        && !h.truth(read::stopped(h, state)?)
        && cursor(h, state)? < h.collection_len(h.fixed(owner, queue::CONTINUATION_INPUTS)))
}

fn at_frame(h: &Heap, input: V, frame: V) -> R {
    let current = h.rest(input, &[])?;
    write::frame(h, current, frame)?;
    Ok(current)
}

fn collect(
    h: &Heap,
    owner: V,
    phase: V,
    frame: V,
    anchor: V,
    state: V,
    plan: V,
) -> Result<Vec<Ready>, V> {
    let now = h.num(frame);
    let declarations = h.fixed(owner, queue::DECLARATION_ORDER);
    let order = |item| h.num(h.map_value(declarations, item));
    let inputs = h.fixed(owner, queue::INPUTS);
    let mut next = h.num(h.fixed(owner, queue::NEXT_INPUT_INDEX)) as usize;
    let mut ready = Vec::new();
    while next < h.collection_len(inputs) {
        let input = h.array_get(inputs, next);
        let scheduled = h.num(read::frame(h, input)?);
        if scheduled > now {
            break;
        }
        next += 1;
        h.write_fixed(owner, queue::NEXT_INPUT_INDEX, V::num(next as f64));
        ready.push(Ready {
            input,
            frame: scheduled,
            order: order(input),
            source: Source::Fixed,
        });
    }

    let active = h.fixed(owner, queue::ACTIVE_GROUPS);
    for i in 0..h.collection_len(active) {
        let group = h.array_get(active, i);
        let progress = read::state(h, group)?;
        let previous = read::previous(h, progress)?;
        let input = h.array_get(read::inputs(h, group)?, cursor(h, progress)?);
        if h.truth(read::stopped(h, progress)?)
            || previous == V::NULL
            || input == V::U
            || now <= h.num(read::frame(h, previous)?)
            || !h.truth(call::can_continue(h, phase)?.invoke(h, phase, &[previous])?)
        {
            continue;
        }
        ready.push(Ready {
            input: at_frame(h, input, frame)?,
            frame: now,
            order: order(input),
            source: Source::Group(group),
        });
    }

    if !plan.is_nullish() && !h.truth(read::stopped(h, state)?) {
        let next = h.array_get(
            h.fixed(owner, queue::CONTINUATION_INPUTS),
            cursor(h, state)?,
        );
        let previous = read::previous(h, state)?;
        if next != V::U && !previous.is_nullish() && now > h.num(read::frame(h, previous)?) {
            let priority = if read::mode(h, plan)? == k::RECURSIVE {
                order(anchor)
            } else {
                f64::INFINITY
            };
            ready.push(Ready {
                input: at_frame(h, next, frame)?,
                frame: now,
                order: priority,
                source: Source::Continuation,
            });
        }
    }
    Ready::sort(&mut ready);
    Ok(ready)
}

fn update_group(
    h: &Heap,
    owner: V,
    group: V,
    phase: V,
    current: V,
    accepted: bool,
) -> Result<(), V> {
    let state = read::state(h, group)?;
    let next = cursor(h, state)? + 1;
    write::previous(h, state, current)?;
    write::next_index(h, state, V::num(next as f64))?;
    match group_transition(accepted, next, h.collection_len(read::inputs(h, group)?)) {
        Transition::Stop => {
            queue::stop_group(h, owner, &[phase, group, k::INPUT_REJECTED])?;
        }
        Transition::Complete => {
            queue::deactivate(h, owner, &[group])?;
        }
        Transition::Activate => {
            let active = h.fixed(owner, queue::ACTIVE_GROUPS);
            let order = h.num(read::order(h, group)?);
            let mut i = h.collection_len(active);
            while i > 0 {
                let previous = h.array_get(active, i - 1);
                if h.num(read::order(h, previous)?) <= order {
                    break;
                }
                h.array_set(active, i, previous)?;
                i -= 1;
            }
            h.array_set(active, i, group)?;
        }
        Transition::Continue => {}
    }
    Ok(())
}

pub(super) fn apply(h: &Heap, owner: V, phase: V) -> R {
    let frame = read::frame(h, phase)?;
    let state = continuation(h, owner)?;
    let plan = h.fixed(owner, queue::PLAN);
    let anchor = h.array_get(h.fixed(owner, queue::CONTINUATION_INPUTS), 0);
    let ready = collect(h, owner, phase, frame, anchor, state, plan)?;
    for entry in ready {
        let input = entry.input;
        match entry.source {
            Source::Continuation => {
                let previous = read::previous(h, state)?;
                if !h.truth(read::stopped(h, state)?)
                    && !previous.is_nullish()
                    && !plan.is_nullish()
                {
                    let skill = call::resolve_continuation(h, phase)?.invoke(
                        h,
                        phase,
                        &[input, previous, plan],
                    )?;
                    if skill != V::U {
                        let selected = if read::skill_id(h, input)? == skill {
                            input
                        } else {
                            let selected = h.rest(input, &[])?;
                            write::skill_id(h, selected, skill)?;
                            selected
                        };
                        queue::submit_continuation(h, owner, &[phase, selected])?;
                    }
                }
                continue;
            }
            // 前面的固定输入可能恰好在本帧切断此组。
            Source::Group(group) if h.truth(read::stopped(h, read::state(h, group)?)?) => continue,
            _ => {}
        }
        let id = read::cast_id(h, input)?;
        let same_anchor = anchor != V::U && id == read::cast_id(h, anchor)?;
        let compact = !plan.is_nullish() && read::mode(h, plan)? == k::COMPACT;
        if anchor != V::U
            && !same_anchor
            && !compact
            && read::operator_id(h, input)? == read::operator_id(h, anchor)?
            && read::previous(h, state)? != V::NULL
        {
            write::stopped(h, state, V::T)?;
        }
        let accepted =
            h.truth(call::submit(h, phase)?.invoke(h, phase, &[input, read::frame(h, phase)?])?);
        let group = if id == V::U {
            V::U
        } else {
            h.map_value(h.fixed(owner, queue::GROUP_BY_CAST_ID), id)
        };
        if group != V::U {
            update_group(h, owner, group, phase, at_frame(h, input, frame)?, accepted)?;
        }
        if matches!(entry.source, Source::Fixed) && accepted {
            queue::stop_other_groups_for_input(h, owner, &[phase, input, group])?;
        }
        if same_anchor {
            write::previous(h, state, at_frame(h, input, frame)?)?;
            if !accepted && !compact {
                write::stopped(h, state, V::T)?;
            }
        }
    }
    Ok(V::U)
}
