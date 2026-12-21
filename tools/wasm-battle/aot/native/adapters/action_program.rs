//! 编译可跨实例重用的动作指令。动作在宏参数替换后才有确定的输入，
//! 因而缓存的是具体定义对象，不使用可能在不同图中重复的节点 ID。
use super::*;
use crate::battle::actions::{BranchOutput, BranchPlan};
use step_bridge::programs::{InitialData, Instruction, OperationState};

/// 参数替换只在本次宏调用内记忆。替换后的对象仍按自身身份进入指令缓存。
pub(crate) fn macro_parameters(h: &Heap, args: V) -> R {
    let memo = h.collection_new("WeakMap", &[])?;
    Ok(h.function(substitute, &[args, memo], V::U))
}
fn substitute(h: &Heap, closure: V, _: V, args: &[V]) -> R {
    replace(
        h,
        h.capture(closure, 0),
        h.capture(closure, 1),
        arg(args, 0),
    )
}
fn replace(h: &Heap, args: V, memo: V, item: V) -> R {
    if !item.is_ref() || h.is_function(item) {
        return Ok(item);
    }
    if h.contains(k::ACTION_GRAPH, item)
        || (h.contains(k::GRAPH, item)
            && h.contains(k::ENTRY, item)
            && h.contains(k::CALL_SITE, item))
    {
        return Ok(item);
    }
    let cached = h.map_value(memo, item);
    if cached != V::U {
        return Ok(cached);
    }
    let result = if h.collection_name(item) == "Array" {
        let mut changed = false;
        let mut values = h.array_values(item);
        for slot in &mut values {
            if *slot == V::HOLE {
                continue;
            }
            let output = replace(h, args, memo, *slot)?;
            changed |= !h.eq(*slot, output);
            *slot = output;
        }
        if changed {
            h.array(values)
        } else {
            item
        }
    } else if read::kind(h, item)? == k::PARAMETER {
        let name = read::parameter(h, item)?;
        if !name.is_str() || !h.has_own(args, name) {
            return Err(h.error(&format!(
                "macro parameter '{}' has no argument at this call site",
                h.string(name)
            )));
        }
        return h.get(args, name);
    } else {
        let mut changed = false;
        let mut fields = h.entries(item)?;
        for (_, slot) in &mut fields {
            let output = replace(h, args, memo, *slot)?;
            changed |= !h.eq(*slot, output);
            *slot = output;
        }
        if changed {
            h.from_fields(fields, false)
        } else {
            item
        }
    };
    h.table_call(memo, "set", &[item, result])?;
    Ok(result)
}

pub(super) fn instruction(h: &Heap, action: V) -> Result<Instruction, V> {
    h.action_programs
        .steps
        .resolve(action, || compile(h, action))
}

fn compile(h: &Heap, action: V) -> Result<Instruction, V> {
    use Instruction::*;
    let kind = read::kind(h, action)?;
    let parameters = || read::parameters(h, action);
    let body = || entry(h, read::body(h, action)?);
    Ok(match kind {
        k::ANY_CONDITION => Test(Condition::Any(read::conditions(h, action)?)),
        k::CHECK_CONDITION => Test(Condition::Check(read::condition(h, parameters()?)?)),
        k::INVERT_NEXT_RESULT => Test(Condition::Invert),
        k::IF_ELSE | k::CONDITIONAL | k::SWITCH | k::PHYSICS_CAST => {
            let always_next =
                kind != k::PHYSICS_CAST && read::always_next(h, parameters()?)? == V::T;
            let port = |reference| -> Result<BranchOutput<V>, V> {
                Ok(BranchOutput {
                    value: V::U,
                    entry: entry(h, reference)?,
                })
            };
            let (kind, input, outputs) = match kind {
                k::SWITCH => {
                    let args = read::options(h, action)?;
                    let mut ports = Vec::with_capacity(h.collection_len(args));
                    for i in 0..h.collection_len(args) {
                        let option = h.array_get(args, i);
                        ports.push(BranchOutput {
                            value: read::value(h, option)?,
                            entry: entry(h, read::sequence(h, option)?)?,
                        });
                    }
                    (BranchKind::Switch, read::choice(h, parameters()?)?, ports)
                }
                k::PHYSICS_CAST => (
                    BranchKind::Physics,
                    parameters()?,
                    vec![
                        port(read::when_hit(h, action)?)?,
                        port(read::when_miss(h, action)?)?,
                    ],
                ),
                _ => {
                    let conditional = kind == k::CONDITIONAL;
                    let test =
                        read::condition(h, if conditional { parameters()? } else { action })?;
                    let yes = port(read::when_true(h, action)?)?;
                    let no = read::when_false(h, action)?;
                    if conditional && no == V::U && !always_next {
                        return Ok(Guard {
                            condition: test,
                            entry: yes.entry,
                        });
                    }
                    let outputs = if conditional && no == V::U {
                        vec![yes]
                    } else {
                        vec![yes, port(no)?]
                    };
                    (
                        if conditional {
                            BranchKind::Conditional
                        } else {
                            BranchKind::IfElse
                        },
                        test,
                        outputs,
                    )
                }
            };
            Branch(Rc::new(BranchPlan {
                kind,
                input,
                always_next,
                outputs: outputs.into_boxed_slice(),
            }))
        }
        k::CALL_MACRO => Macro {
            entry: read::entry(h, action)?,
            program: V::U,
            ids: read::node_bindings(h, action)?,
            args: read::arguments(h, action)?,
        },
        k::CALL_RESOURCE => {
            let resource = read::entry(h, action)?;
            Macro {
                entry: read::entry(h, resource)?,
                program: read::graph(h, resource)?,
                ids: V::U,
                args: V::U,
            }
        }
        k::ONCE => Once {
            entry: body()?,
            key: read::delayed_trigger_input_key(h, parameters()?)?,
        },
        k::FOR_EACH_CONTEXT_TARGET => Targets {
            parameters: parameters()?,
            entry: body()?,
        },
        k::JUMP_TIMELINE => Jump {
            condition: read::condition(h, action)?,
            destination: read::destination_frame(h, parameters()?)?,
        },
        k::PLAY_ANIMATION => Animation {
            parameters: parameters()?,
            entry: entry(h, read::on_end(h, action)?)?,
        },
        k::REPEAT_EACH_TICK => repetition(h, parameters()?, body()?)?,
        k::AURA => Aura {
            parameters: parameters()?,
            enter: entry(h, read::on_enter(h, action)?)?,
            exit: entry(h, read::on_exit(h, action)?)?,
        },
        k::LISTEN_FOR_TAG_QUERY | k::LISTEN_FOR_COMBAT_EVENTS | k::SHOW_COMBO_RING_QTE => External,
        k::LAUNCH_PROJECTILE => Projectile,
        k::SET_HEALTH_FLOOR => HealthFloor {
            domain: defs::step_domain(kind).expect("health floor operation"),
            state: defs::operation_state(h, &[action])?,
            after: read::after_set(h, action)?,
        },
        k::FIND_TARGETS => {
            let interval = read::continuous_interval_seconds(h, parameters()?)?;
            let domain = defs::step_domain(kind).expect("target query operation");
            if interval == V::U {
                Operation {
                    domain,
                    state: defs::operation_state(h, &[action])?,
                    anonymous_damage: false,
                }
            } else {
                Continuous {
                    domain,
                    interval: h.num(interval) as f32,
                }
            }
        }
        k::REACH_SKILL_OPERABLE_BOUNDARY => Boundary {
            skills: read::skill_ids(h, parameters()?)?,
        },
        k::MARK_CURRENT_SKILL_CAN_DASH | k::MARK_CURRENT_SKILL_CAN_INTERRUPT => {
            Mark { method: kind }
        }
        _ => match defs::step_domain(kind) {
            None => External,
            Some(domain) => Operation {
                domain,
                state: defs::operation_state(h, &[action])?,
                anonymous_damage: kind == k::DEAL_DAMAGE && read::key(h, action)? == V::U,
            },
        },
    })
}

fn repetition(h: &Heap, parameters: V, entry: V) -> Result<Instruction, V> {
    let channel = read::native_channeling(h, parameters)?;
    if channel != V::U {
        return Ok(Instruction::Channel {
            rule: Rc::new(Channel {
                catch_up: h.truth(read::catch_up_missed_ticks(h, channel)?),
                each_frame: h.truth(read::execute_each_frame(h, channel)?),
                interval: h.num(read::trigger_interval_seconds(h, channel)?) as f32,
                max_per_target: h.num(read::max_count_per_target(h, channel)?),
                target_interval: h.num(read::target_trigger_interval_seconds(h, channel)?) as f32,
            }),
            target: read::target(h, channel)?,
            entry,
        });
    }
    let tick = read::native_tick_interval(h, parameters)?;
    let execute = read::native_execute_interval(h, parameters)?;
    let v2 = read::native_tick_interval_v2(h, parameters)?;
    let (mode, spec) = if h.truth(v2) {
        (RepeatMode::TickV2, v2)
    } else if tick != V::U {
        (RepeatMode::Tick, tick)
    } else if execute != V::U {
        (RepeatMode::Execute, execute)
    } else {
        (RepeatMode::Plain, V::U)
    };
    let interval = if spec == V::U {
        0.0
    } else {
        h.num(read::interval_seconds(h, spec)?)
    };
    let rule = Rc::new(Repeat {
        mode,
        persistent: execute != V::U,
        each_frame: spec != V::U
            && (h.truth(read::execute_each_frame(h, spec)?)
                || (mode != RepeatMode::Execute && (interval as f32) < 0.0329900011_f32)),
        interval,
        total: if mode == RepeatMode::TickV2 {
            h.num(read::total_tick_count(h, spec)?)
        } else {
            0.0
        },
        duration: if mode == RepeatMode::TickV2 {
            h.num(read::total_duration_seconds(h, spec)?)
        } else {
            0.0
        },
    });

    Ok(Instruction::Repeat { rule, entry })
}

pub(super) fn state(h: &Heap, step: V, shape: OperationState, saved: V) -> R {
    let kind = match shape {
        OperationState::Stateless => k::STATELESS,
        OperationState::Record { .. } => read::kind(h, step)?,
    };
    if h.truth(saved) {
        if read::kind(h, saved)? != kind {
            return Err(h.error(&format!("expected {} step data", h.string(kind))));
        }
        return Ok(saved);
    }
    let OperationState::Record { layout, initial } = shape else {
        return Ok(defs::stateless(h));
    };
    Ok(match initial {
        InitialData::Kind => h.record(layout, &[kind]),
        InitialData::EmptyList => h.record(layout, &[kind, h.array(Vec::new())]),
        InitialData::EmptyReference => h.record(layout, &[kind, V::NULL]),
        InitialData::Disabled => h.record(layout, &[kind, V::F]),
        InitialData::Counter => h.record(layout, &[kind, V::num(0.0)]),
        InitialData::RegistrationList => h.record(layout, &[kind, V::F, h.array(Vec::new())]),
    })
}
