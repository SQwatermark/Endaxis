//! 组成员的持久身份和单场实例仍分别留在 runtimeState.members 和 #members。
//! 启停、增强可以同步触发新的施加或消耗，跨回调只持有句柄。
use super::{
    battle::buffs::{Priority, StackCount, Stacking},
    buff_stacking_ports::{
        self as port, buff_stacking_group as group, combat_buff as buff, keys as k, read, write,
    },
    buffs::instance,
    buffs_ports::{combat_buff as slots, read as fields},
    *,
};

struct Group<'a> {
    h: &'a Heap,
    owner: V,
    state: V,
    members: V,
}

impl<'a> Group<'a> {
    #[inline]
    fn new(h: &'a Heap, owner: V) -> Self {
        Self {
            h,
            owner,
            state: h.fixed(owner, group::RUNTIME_STATE),
            members: h.fixed(owner, group::MEMBERS),
        }
    }

    #[inline]
    fn count(&self) -> Result<StackCount, V> {
        Ok(StackCount {
            current: read::current_stack_count(self.h, self.state)?.number(),
            limit: read::max_stack_count(self.h, self.state)?.number(),
        })
    }

    fn first_active(&self) -> R {
        let h = self.h;
        let mut cursor = h.local_iter(self.members)?;
        while let Some((_, member)) = h.local_pair(&mut cursor)? {
            if !instance(h, member, ()).lifecycle(|s| s.finished) {
                return Ok(member);
            }
        }
        Ok(V::U)
    }

    fn recount(&self, layers: bool) -> R {
        let h = self.h;
        let mut count = 0.0;
        let mut cursor = h.local_iter(self.members)?;
        while let Some((_, member)) = h.local_pair(&mut cursor)? {
            instance(h, member, ()).lifecycle(|s| {
                if !s.finished {
                    count += if layers { s.enhance_count } else { 1.0 };
                }
            });
        }
        write::current_stack_count(h, self.state, V::num(count))?;
        Ok(V::U)
    }

    // 排序前一次读取数值，随后依次启停时必须重新检查成员是否仍存活。
    fn ranked(&self, active_only: bool) -> Result<Vec<(V, Priority)>, V> {
        let h = self.h;
        let mut list = Vec::with_capacity(h.collection_len(self.members));
        let mut cursor = h.local_iter(self.members)?;
        while let Some((_, member)) = h.local_pair(&mut cursor)? {
            let (finished, duration) =
                instance(h, member, ()).lifecycle(|s| (s.finished, s.remaining_duration));
            if active_only && finished {
                continue;
            }
            list.push((
                member,
                Priority {
                    value: read::priority(h, h.fixed(member, slots::STATE))?.number(),
                    instance: h.fixed(member, slots::INSTANCE_ID).number(),
                    duration,
                },
            ));
        }
        list.sort_by(|(_, a), (_, b)| a.compare(b));
        Ok(list)
    }

    fn refresh_priority(&self) -> Result<(), V> {
        let h = self.h;
        let limit = if fields::stacking_type(h, self.state)? == k::HIGH_PRIORITY {
            1.0
        } else {
            read::max_stack_count(h, self.state)?.number()
        };
        let mut enabled = 0.0;
        for (member, _) in self.ranked(false)? {
            if instance(h, member, ()).lifecycle(|s| s.finished) {
                continue;
            }
            if enabled < limit {
                buff::enable(h, member, &[])?;
            } else {
                buff::disable(h, member, &[])?;
            }
            enabled += 1.0;
        }
        Ok(())
    }

    fn publish(&self, member: V) -> Result<(), V> {
        let h = self.h;
        let id = h.fixed(member, slots::INSTANCE_ID);
        h.table_call(self.members, "set", &[id, member])?;
        let ids = read::members(h, self.state)?;
        h.array_set(ids, h.collection_len(ids), id)?;
        Ok(())
    }

    fn allocate(&self, kind: Stacking, definition: V, source: V, options: V) -> R {
        let h = self.h;
        let enhanced = kind.enhancement();
        let limited = matches!(kind, Stacking::Stack | Stacking::HighPriorityWithMaxStack)
            && read::current_stack_count(h, self.state)?.number() == 0.0;
        let limit = if enhanced || limited {
            port::resolve_buff_count(
                h,
                &[
                    fields::id(h, definition)?,
                    h.str("max stack count"),
                    read::max_stack_count(h, definition)?,
                    port::incoming_blackboard(h, &[definition, options])?,
                ],
            )?
        } else {
            V::num(0.0)
        };
        let member = port::combat_buff_container::allocate_buff(
            h,
            h.fixed(self.owner, group::OWNER),
            &[definition, source, options],
        )?;
        buff::attach_stacking_group(h, member, &[self.owner])?;
        if limited {
            write::max_stack_count(h, self.state, limit)?;
        }
        // 不同叠层方式在 enable 时可见的组成员不同，不能提前统一登记。
        if kind == Stacking::Stack {
            if self.count()?.full() {
                if let Some((last, _)) = self.ranked(true)?.last() {
                    buff::finish(h, *last, &[k::OTHER, V::NULL])?;
                }
            }
            self.publish(member)?;
            self.recount(false)?;
            buff::enable(h, member, &[])?;
        } else if kind.priority() {
            self.publish(member)?;
            let count = read::current_stack_count(h, self.state)?.number();
            write::current_stack_count(h, self.state, V::num(count + 1.0))?;
            self.refresh_priority()?;
        } else {
            buff::enable(h, member, &[])?;
            self.publish(member)?;
            if enhanced {
                write::current_stack_count(h, self.state, V::num(1.0))?;
                write::max_stack_count(h, self.state, limit)?;
                if kind != Stacking::TimedGrowingEnhance {
                    after_enhance(h, member, source, options)?;
                }
            }
        }
        Ok(member)
    }

    fn update(&self, kind: Stacking, member: V, definition: V, source: V, options: V) -> R {
        let h = self.h;
        if kind == Stacking::Unique {
            return Ok(V::NULL);
        }
        if kind == Stacking::Modify {
            buff::modify(h, member, &[options])?;
            return Ok(member);
        }

        // 时长从本次输入求值，求值失败时还不能发送增强事件。
        let duration = if matches!(kind, Stacking::Enhance | Stacking::TimedGrowingEnhance) {
            V::NULL
        } else {
            port::resolve_buff_duration(
                h,
                &[
                    definition,
                    port::incoming_blackboard(h, &[definition, options])?,
                ],
            )?
        };
        if kind.enhancement() {
            let previous = read::current_stack_count(h, self.state)?.number();
            buff::execute_before_enhance(h, member, &[source])?;
            let count = self.count()?;
            if count.can_enhance() {
                write::current_stack_count(h, self.state, V::num(count.current + 1.0))?;
                buff::enhance(h, member, &[source, options])?;
            }
            if kind == Stacking::TimedGrowingEnhance {
                let next = self.count()?;
                if previous < next.limit && next.full() {
                    buff::reset_timed_growth_period(h, member, &[])?;
                }
            }
        }
        match kind {
            Stacking::Refresh | Stacking::EnhanceAndRefresh => {
                buff::refresh_duration(h, member, &[duration])?;
            }
            Stacking::Extend => {
                buff::extend_duration(h, member, &[duration])?;
            }
            Stacking::OverwriteDuration | Stacking::EnhanceAndOverwriteDuration => {
                buff::overwrite_duration(h, member, &[duration])?;
            }
            _ => {}
        }
        if kind.enhancement() {
            after_enhance(h, member, source, options)?;
        }
        Ok(member)
    }
}

fn after_enhance(h: &Heap, member: V, source: V, options: V) -> Result<(), V> {
    let info = if options.is_nullish() {
        V::NULL
    } else {
        read::skill_cast_info(h, options)?
    };
    buff::execute_after_enhance(
        h,
        member,
        &[source, if info.is_nullish() { V::NULL } else { info }],
    )?;
    Ok(())
}

pub(super) fn refresh_after_finish(h: &Heap, owner: V) -> R {
    let g = Group::new(h, owner);
    g.recount(false)?;
    if matches!(
        fields::stacking_type(h, g.state)?,
        k::HIGH_PRIORITY | k::HIGH_PRIORITY_WITH_MAX_STACK
    ) {
        g.refresh_priority()?;
    }
    Ok(V::U)
}

pub(super) fn refresh_after_enhance_decrease(h: &Heap, owner: V) -> R {
    Group::new(h, owner).recount(true)
}

pub(super) fn can_timed_grow(h: &Heap, owner: V, member: V) -> R {
    let g = Group::new(h, owner);
    Ok(V::bool(
        fields::stacking_type(h, g.state)? == k::TIMED_GROWING_ENHANCE
            && h.map_value(g.members, h.fixed(member, slots::INSTANCE_ID)) != V::U
            && !instance(h, member, ()).lifecycle(|s| s.finished)
            && g.count()?.can_enhance(),
    ))
}

pub(super) fn stack(h: &Heap, owner: V, definition: V, source: V, options: V) -> R {
    let g = Group::new(h, owner);
    let previous = fields::stacking_type(h, g.state)?;
    let incoming = fields::stacking_type(h, definition)?;
    if incoming != previous {
        return Err(h.error(&format!(
            "buff stacking key '{}' changed type from '{}' to '{}'",
            h.string(h.fixed(owner, group::KEY)),
            h.string(previous),
            h.string(incoming)
        )));
    }
    let kind = match previous {
        k::STACK => Stacking::Stack,
        k::HIGH_PRIORITY => Stacking::HighPriority,
        k::HIGH_PRIORITY_WITH_MAX_STACK => Stacking::HighPriorityWithMaxStack,
        k::UNLIMITED => Stacking::Unlimited,
        k::UNIQUE => Stacking::Unique,
        k::MODIFY => Stacking::Modify,
        k::REFRESH => Stacking::Refresh,
        k::EXTEND => Stacking::Extend,
        k::OVERWRITE_DURATION => Stacking::OverwriteDuration,
        k::ENHANCE => Stacking::Enhance,
        k::ENHANCE_AND_REFRESH => Stacking::EnhanceAndRefresh,
        k::ENHANCE_AND_OVERWRITE_DURATION => Stacking::EnhanceAndOverwriteDuration,
        k::TIMED_GROWING_ENHANCE => Stacking::TimedGrowingEnhance,
        _ => {
            return Err(h.error(&format!(
                "buff stacking type '{}' is not implemented",
                h.string(previous)
            )))
        }
    };
    if !kind.creates_instance() {
        let existing = g.first_active()?;
        if existing != V::U {
            return g.update(kind, existing, definition, source, options);
        }
    }
    g.allocate(kind, definition, source, options)
}
