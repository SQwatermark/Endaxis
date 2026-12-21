//! 定义入口与容器共享同一条准入路径。发生部位转移时由真正接收者发布施加事件。
use super::{
    buff_application_ports::{
        self as port, buff_definition_operation_target as target, call,
        combat_buff_container as container, keys as k, read,
    },
    buff_tick::Target,
    buffs::{add_with, Hooks},
    buffs_ports::read::apply_tags,
    *,
};
use std::rc::Rc;

pub(super) fn bind(h: &Heap, definitions: V, bindings: V) -> R {
    let events = read::before_immunity_events(h, bindings)?;
    let callback = |o: V, method: Method| (!method.is_nullish()).then(|| method.bind(h, o));
    let (before_output, before_added) = if events.is_nullish() {
        (None, None)
    } else {
        (
            callback(events, call::before_output(h, events)?),
            callback(events, call::before_added(h, events)?),
        )
    };
    let target = Target {
        definitions: call::get(h, definitions)?.bind(h, definitions),
        inline: h.collection_new("WeakMap", &[])?,
        before_output,
        before_added,
        before_applied: callback(bindings, call::on_before_buff_applied(h, bindings)?),
        before_stack: callback(bindings, call::on_before_buff_added(h, bindings)?),
        applied: callback(bindings, call::on_buff_applied(h, bindings)?),
        output: callback(bindings, call::on_output_buff(h, bindings)?),
    };
    Ok(h.alloc(Data::BuffTarget(Rc::new(target))))
}

fn with_target<T>(h: &Heap, owner: V, read: impl FnOnce(&Rc<Target>) -> T) -> T {
    h.read(h.fixed(owner, target::INLINE_DEFINITIONS), |data| {
        let Data::BuffTarget(target) = data else {
            unreachable!()
        };
        read(target)
    })
}

pub(super) fn inline(h: &Heap, owner: V) -> V {
    with_target(h, owner, |target| target.inline)
}

fn default(value: V, fallback: V) -> V {
    if value.is_nullish() {
        fallback
    } else {
        value
    }
}

fn tags(h: &Heap, definition: V) -> R {
    let tags = apply_tags(h, definition)?;
    Ok(if tags.is_nullish() {
        h.array(Vec::new())
    } else {
        tags
    })
}

// 缺省字段与字段值为 null 的含义不同。沿用事件的枚举顺序，不创建中间展开对象。
struct Event {
    fields: [(V, V); 10],
    count: usize,
}

impl Event {
    /// 两个免疫前回调不带 isExtra，分别持有独立的终止标志。其余引用按浅拷贝共享。
    fn allowed(&self, h: &Heap, bindings: &Target) -> Result<bool, V> {
        if bindings.before_output.is_none() && bindings.before_added.is_none() {
            return Ok(true);
        }
        let mut info = [(V::U, V::U); 10];
        let mut n = 0;
        for &field in &self.fields[..self.count] {
            if field.0 != k::IS_EXTRA {
                info[n] = field;
                n += 1;
            }
        }
        for publish in [bindings.before_output, bindings.before_added]
            .into_iter()
            .flatten()
        {
            info[n] = (k::TERMINATION, h.object(&[(k::IS_TERMINATED, V::F)]));
            let event = h.object(&info[..=n]);
            publish.invoke(h, &[event])?;
            if h.truth(read::is_terminated(h, read::termination(h, event)?)?) {
                return Ok(false);
            }
        }
        Ok(true)
    }
    fn published(&self, h: &Heap, bindings: &Target) -> V {
        if bindings.before_applied.is_none()
            && bindings.before_stack.is_none()
            && bindings.applied.is_none()
            && bindings.output.is_none()
        {
            V::U
        } else {
            h.object(&self.fields[..self.count])
        }
    }
}

fn event(h: &Heap, owner_id: V, request: V, definition: V) -> Result<Event, V> {
    let mut fields = [(V::U, V::U); 10];
    let mut count = 0;
    let mut push = |key: V, value: V| {
        fields[count] = (key, value);
        count += 1;
    };
    let part = read::part_transfer_info(h, request)?;
    if part != V::U {
        push(k::PART_TRANSFER_INFO, part);
    }
    let physical = read::physical_infliction_type(h, request)?;
    if physical != V::U {
        push(k::PHYSICAL_INFLICTION_TYPE, physical);
    }
    let parent = read::produced_by(h, request)?;
    if parent != V::U {
        push(k::PRODUCED_BY, parent);
    }
    push(k::TARGET_ID, owner_id);
    push(k::BUFF_ID, read::buff_id(h, request)?);
    push(k::SOURCE_ID, read::source_id(h, request)?);
    push(k::BUFF_TAGS, tags(h, definition)?);
    push(
        k::SKILL_CAST_INFO,
        default(read::skill_cast_info(h, request)?, V::NULL),
    );
    push(k::IS_EXTRA, default(read::is_extra(h, request)?, V::F));
    let icon = read::icon_duration_source_target_id(h, request)?;
    if icon != V::U {
        push(k::ICON_DURATION_SOURCE_TARGET_ID, icon);
    }
    Ok(Event { fields, count })
}

fn forward(h: &Heap, recipient: V, owner_id: V, request: V) -> R {
    let apply = read::apply_scoped(h, recipient)?;
    if apply == V::U {
        let id = h.string(read::owner_id(h, recipient)?);
        return Err(h.error(&format!(
            "Buff recipient '{id}' cannot return an applied instance"
        )));
    }
    let forwarded = h.spread(h.object(&[]), request)?;
    let transfer = port::copy_enemy_part_transfer_info(
        h,
        &[
            read::part_transfer_info(h, request)?,
            read::owner_id(h, recipient)?,
            owner_id,
        ],
    )?;
    h.define(forwarded, k::PART_TRANSFER_INFO, transfer);
    h.call(apply, recipient, &[forwarded])
}

pub(super) fn apply(h: &Heap, owner: V, request: V) -> R {
    apply_scoped(h, owner, request).map(|handle| V::bool(handle != V::NULL))
}

pub(super) fn apply_scoped(h: &Heap, owner: V, request: V) -> R {
    let bindings = with_target(h, owner, Rc::clone);
    let inline = read::definition(h, request)?;
    let id = read::buff_id(h, request)?;
    let definition = if inline == V::U {
        bindings.definitions.invoke(h, &[id])?
    } else {
        target::bind_inline_definition(h, owner, &[id, inline])?
    };
    if definition == V::U {
        return Err(h.error(&format!("unknown combat buff '{}'", h.string(id))));
    }

    let container = h.fixed(owner, target::CONTAINER);
    let owner_id = h.fixed(container, container::OWNER_ID);
    let resolve = h.fixed(owner, target::RESOLVE_APPLICATION_RECIPIENT);
    if !resolve.is_nullish() {
        let recipient = h.call(resolve, owner, &[tags(h, definition)?])?;
        if recipient != V::U && recipient != owner {
            return forward(h, recipient, owner_id, request);
        }
    }

    let event = event(h, owner_id, request, definition)?;
    let apply = || -> R {
        if !event.allowed(h, &bindings)? {
            return Ok(V::NULL);
        }
        add_with(
            h,
            container,
            definition,
            read::source_id(h, request)?,
            request,
            Hooks::Applied {
                bindings: &bindings,
                event: event.published(h, &bindings),
            },
        )
    };
    match apply() {
        Err(error) if error.is_ref() && h.read(error, |data| matches!(data, Data::Error)) => {
            let action = default(read::source_action_id(h, request)?, id);
            let message = h.string(read::message(h, error)?);
            let failure = h.error(&format!(
                "failed to apply combat buff '{}' from action '{}': {message}",
                h.string(id),
                h.string(action)
            ));
            h.define(failure, k::CAUSE, error);
            Err(failure)
        }
        other => other,
    }
}
