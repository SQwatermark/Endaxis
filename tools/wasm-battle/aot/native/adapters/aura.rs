//! ActionGraphExecution 中光环的子图绑定、目标同步及退出。作用中的 Buff 引用由原切面独占。
use super::*;
use step_bridge::AuraBinding;

struct Aura<'a> {
    graph: Context<'a>,
    binding: &'a AuraBinding,
}

pub(super) fn bind(c: &mut Context<'_>, parameters: V, enter: V, exit: V) -> Result<Node, V> {
    let h = c.h;
    c.data(k::GRAPH_AURA, "Aura", || {
        Ok(h.record(
            defs::AURA,
            &[
                k::GRAPH_AURA,
                V::F,
                h.array(Vec::new()),
                h.array(Vec::new()),
            ],
        ))
    })?;
    let influences = read::influences(h, c.data)?;
    let counts = read::influence_counts(h, c.data)?;
    let runtime = h.fixed(c.host, host::RUNTIME);
    let operations = read::aura(h, h.fixed(runtime, runtime::OPERATIONS))?;
    if !h.truth(operations) {
        return Err(h.error("Aura Buff operations are not configured"));
    }
    let changed = call::active_changed(h, operations)?;
    let binding = Box::new(AuraBinding {
        parameters,
        influences,
        counts,
        enter,
        exit,
        callbacks: if enter == V::NULL && exit == V::NULL {
            V::U
        } else {
            h.collection_new("Map", &[])?
        },
        changed: (!changed.is_nullish()).then(|| changed.bind(h, operations)),
        targets: call::targets(h, operations)?.bind(h, operations),
        apply: call::apply(h, operations)?.bind(h, operations),
        finish: call::finish(h, operations)?.bind(h, operations),
    });
    // 切面恢复只绑定已存在的程序，不重发进入和退出。
    if binding.callbacks != V::U {
        let aura = Aura {
            graph: *c,
            binding: &binding,
        };
        for index in 0..h.collection_len(influences) {
            if h.array_has(influences, index) {
                aura.pair(index)?;
            }
        }
    }
    Ok(Node::Aura(binding))
}

pub(super) fn run(graph: Context<'_>, binding: &AuraBinding, phase: Phase, argument: V) -> R {
    sequence::aura(&Aura { graph, binding }, phase, argument)?;
    Ok(if phase == Phase::Execute { V::T } else { V::U })
}

impl Aura<'_> {
    fn context(&self) -> V {
        self.graph.h.fixed(self.graph.host, host::CONTEXT)
    }

    fn pair(&self, index: usize) -> R {
        let h = self.graph.h;
        let binding = self.binding;
        if binding.callbacks == V::U {
            return Ok(V::U);
        }
        let key = V::num(index as f64);
        let pair = h.map_value(binding.callbacks, key);
        if pair != V::U {
            return Ok(pair);
        }
        let item = h.array_get(binding.influences, index);
        let host = host::with_target(h, self.graph.host, &[read::target(h, item)?, V::T])?;
        let child = |i, entry, saved: fn(&Heap, V) -> R| -> R {
            if entry == V::NULL {
                return Ok(V::U);
            }
            slots::child(
                h,
                self.graph.graph,
                &[
                    self.graph.id,
                    V::num(i),
                    entry,
                    not_null(saved(h, item)?),
                    host,
                    key,
                ],
            )
        };
        let enter = child(0.0, binding.enter, read::enter)?;
        let exit = child(1.0, binding.exit, read::exit)?;
        let state = |child| {
            if child == V::U {
                V::NULL
            } else {
                h.fixed(child, slots::RUNTIME_STATE)
            }
        };
        write::enter(h, item, state(enter))?;
        write::exit(h, item, state(exit))?;
        let pair = h.record(defs::CALLBACKS, &[enter, exit]);
        h.table_call(binding.callbacks, "set", &[key, pair])?;
        Ok(pair)
    }

    fn admit(&self, target: V) -> Result<bool, V> {
        let h = self.graph.h;
        let b = self.binding;
        for i in 0..h.collection_len(b.influences) {
            let item = h.array_get(b.influences, i);
            if h.truth(read::active(h, item)?)
                && port::same_runtime_target(h, &[read::target(h, item)?, target])? == V::T
            {
                return Ok(false);
            }
        }
        let max = read::max_influence_count_per_target(h, b.parameters)?;
        if max != V::U {
            for i in 0..h.collection_len(b.counts) {
                let previous = h.array_get(b.counts, i);
                if port::same_runtime_target(h, &[read::target(h, previous)?, target])? != V::T {
                    continue;
                }
                let count = h.num(read::count(h, previous)?);
                if count >= h.num(max) {
                    return Ok(false);
                }
                write::count(h, previous, V::num(count + 1.0))?;
                return Ok(true);
            }
            let record = h.record(defs::INFLUENCES, &[copy(h, target)?, V::num(1.0)]);
            h.array_set(b.counts, h.collection_len(b.counts), record)?;
        }
        Ok(true)
    }
}

impl sequence::Aura for Aura<'_> {
    type Error = V;
    type Target = V;
    type Targets = V;
    type Reason = V;

    fn active(&self) -> Result<bool, V> {
        Ok(self
            .graph
            .h
            .truth(read::active(self.graph.h, self.graph.data)?))
    }
    fn change_active(&self, active: bool) -> Result<(), V> {
        if let Some(changed) = self.binding.changed {
            changed.invoke(
                self.graph.h,
                &[self.binding.parameters, self.context(), V::bool(active)],
            )?;
        }
        Ok(())
    }
    fn set_active(&self, active: bool) -> Result<(), V> {
        write::active(self.graph.h, self.graph.data, V::bool(active)).map(drop)
    }
    fn clear_counts(&self) -> Result<(), V> {
        self.graph.h.array_resize(self.binding.counts, 0).map(drop)
    }
    fn targets(&self, opening: bool) -> R {
        self.binding.targets.invoke(
            self.graph.h,
            &[self.binding.parameters, self.context(), V::bool(opening)],
        )
    }
    fn target(&self, targets: V, index: usize) -> Option<V> {
        let h = self.graph.h;
        (index < h.collection_len(targets)).then(|| h.array_get(targets, index))
    }
    fn influence_count(&self) -> usize {
        self.graph.h.collection_len(self.binding.influences)
    }
    fn removed(&self, index: usize, targets: V) -> Result<bool, V> {
        let h = self.graph.h;
        let item = h.array_get(self.binding.influences, index);
        Ok(h.truth(read::active(h, item)?)
            && port::includes_runtime_target(h, &[targets, read::target(h, item)?])? == V::F)
    }
    fn enter(&self, target: V) -> Result<(), V> {
        if !self.admit(target)? {
            return Ok(());
        }
        let h = self.graph.h;
        let b = self.binding;
        let index = self.influence_count();
        let buffs = h.array(Vec::new());
        let item = h.record(
            defs::INFLUENCE,
            &[copy(h, target)?, buffs, V::T, V::NULL, V::NULL],
        );
        h.array_set(b.influences, index, item)?;
        let references = b.apply.invoke(h, &[b.parameters, target, self.context()])?;
        if !self.active()? || !h.truth(read::active(h, item)?) {
            b.finish.invoke(h, &[references])?;
            return Ok(());
        }
        let base = h.collection_len(buffs);
        for i in 0..h.collection_len(references) {
            h.array_set(buffs, base + i, h.array_get(references, i))?;
        }
        let pair = self.pair(index)?;
        if pair != V::U {
            let enter = h.fixed(pair, 0);
            if enter != V::U {
                execute(h, enter, true)?;
            }
        }
        Ok(())
    }
    fn leave(&self, index: usize) -> Result<(), V> {
        let h = self.graph.h;
        let item = h.array_get(self.binding.influences, index);
        if !h.truth(read::active(h, item)?) {
            return Ok(());
        }
        write::active(h, item, V::F)?;
        self.binding.finish.invoke(h, &[read::buffs(h, item)?])?;
        h.array_resize(read::buffs(h, item)?, 0)?;
        let pair = self.pair(index)?;
        if pair != V::U {
            let exit = h.fixed(pair, 1);
            if exit != V::U {
                execute(h, exit, true)?;
            }
        }
        Ok(())
    }
    fn close(&self, reason: Option<V>) -> Result<(), V> {
        let h = self.graph.h;
        let callbacks = self.binding.callbacks;
        if callbacks != V::U {
            let mut iter = h.local_iter(callbacks)?;
            while let Some((_, pair)) = h.local_pair(&mut iter)? {
                for i in 0..2 {
                    let child = h.fixed(pair, i);
                    if child == V::U {
                        continue;
                    }
                    if let Some(reason) = reason {
                        reset(h, child, reason)?;
                    } else {
                        end(h, child)?;
                    }
                }
            }
            if reason.is_some() {
                h.table_call(callbacks, "clear", &[])?;
            }
        }
        if reason.is_some() {
            h.array_resize(self.binding.influences, 0)?;
        }
        Ok(())
    }
}
