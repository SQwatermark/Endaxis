//! 在命令结束或一批帧完成后才回收。新对象存活一次即转为常驻，
//! 后续写入会把它加入待检查列表，避免每批都扫描定义、旧切面和已封存回执。
use super::*;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Age {
    New,
    Resident,
    Changed,
}

#[derive(Default)]
pub(super) struct Collector {
    pub(super) fresh: Vec<usize>,
    changed: Vec<usize>,
    live: Vec<bool>,
    last_full: usize,
    batches: u8,
}

const BATCH: usize = 32768;

impl Pool {
    #[inline]
    pub(super) fn changing(&mut self, i: usize) -> &mut Object {
        let object = &mut self.objects[i];
        if object.age == Age::Resident {
            object.age = Age::Changed;
            self.gc.changed.push(i);
        }
        object
    }

    fn full_due(&self) -> bool {
        let surviving = self.objects.len() - self.free.len() - self.gc.fresh.len();
        self.gc.batches >= 7 || surviving > self.gc.last_full + BATCH.max(self.gc.last_full / 2)
    }

    fn sweep(&mut self, i: usize) {
        let obj = &mut self.objects[i];
        if self.gc.live[i] {
            obj.age = Age::Resident;
            if let Data::Collection(c) = &mut obj.data {
                c.retain_live(|key| self.gc.live[key.index()]);
            }
        } else if !matches!(obj.data, Data::Free) {
            let old = std::mem::replace(obj, Object::new(Data::Free));
            self.slots.recycle(old.data);
            self.free.push(i);
        }
    }

    fn collect(&mut self, mut stack: Vec<V>, strings: &mut Strings, full: bool) {
        let Self { objects, gc, .. } = self;
        gc.live.resize(objects.len(), false);
        let mut text = if full {
            gc.live.fill(false);
            strings.marks()
        } else {
            // 未改动的常驻对象只可能指向其他常驻对象。改过的可能指向本批新对象。
            for &i in &gc.changed {
                gc.live[i] = false;
                stack.push(V(REF | i as u64));
            }
            Vec::new()
        };
        let mut weak = Vec::new();
        loop {
            while let Some(x) = stack.pop() {
                if x.is_str() && full {
                    Strings::mark(&mut text, x);
                }
                if !x.is_ref() || gc.live[x.index()] {
                    continue;
                }
                gc.live[x.index()] = true;
                let obj = &objects[x.index()];
                obj.trace(|v| {
                    if v.is_ref() && !gc.live[v.index()] {
                        stack.push(v)
                    } else if full && v.is_str() {
                        Strings::mark(&mut text, v)
                    }
                });
                if let Data::Collection(c) = &obj.data {
                    c.weak_pairs(|k, v| weak.push((k, v)));
                }
            }
            // 弱表中的值本身可能让另一张表的键变为可达。
            for &(k, v) in &weak {
                if gc.live[k.index()] {
                    if v.is_ref() && !gc.live[v.index()] {
                        stack.push(v)
                    } else if full && v.is_str() {
                        Strings::mark(&mut text, v);
                    }
                }
            }
            if stack.is_empty() {
                break;
            }
        }
        if full {
            for i in 0..objects.len() {
                self.sweep(i);
            }
            strings.retain_live(&text);
            self.gc.last_full = self.objects.len() - self.free.len();
            self.gc.batches = 0;
        } else {
            for n in 0..gc.fresh.len() {
                self.sweep(self.gc.fresh[n]);
            }
            for n in 0..self.gc.changed.len() {
                self.sweep(self.gc.changed[n]);
            }
            self.gc.batches += 1;
        }
        self.gc.fresh.clear();
        self.gc.changed.clear();
    }
}

impl Heap {
    fn collect_roots(&self, mut roots: Vec<V>, full: bool, retain: impl FnOnce(&[bool])) {
        roots.extend(self.globals.iter().map(Cell::get));
        roots.extend(self.natives.borrow().values().copied());
        let mut pool = self.pool.borrow_mut();
        pool.collect(roots, &mut self.strings.borrow_mut(), full);
        self.action_programs.retain(&pool.gc.live);
        retain(&pool.gc.live);
    }

    pub(crate) fn collect_session(&self, session: &mut generated::Session, payload: V) {
        let full = {
            let pool = self.pool.borrow();
            if pool.gc.fresh.len() < BATCH {
                return;
            }
            pool.full_due()
        };
        let mut roots = vec![payload];
        session.roots(&mut roots);
        self.collect_roots(roots, full, |marked| session.retain(marked));
    }

    #[cfg(test)]
    pub(crate) fn collect(&self, roots: &[V]) {
        self.collect_roots(roots.to_vec(), true, |_| {});
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mutated_old_object_keeps_new_children_across_batches() {
        let h = Heap::new();
        let ancestor = h.object(&[]);
        let parent = h.object(&[]);
        let k = h.str("nested");
        h.define(ancestor, k, parent);
        h.collect(&[ancestor]);
        let child = h.object(&[]);
        let value = h.str("created in a later batch");
        h.define(parent, k, child);
        h.define(child, k, value);
        h.define(parent, k, child);
        assert_eq!(h.pool.borrow().gc.changed.len(), 1);
        let unused = h.object(&[]);
        h.collect_roots(vec![ancestor], false, |live| {
            assert!(live[child.index()]);
            assert!(!live[unused.index()]);
        });
        let another = h.object(&[]);
        assert_eq!(unused, another);
        h.collect_roots(vec![ancestor], false, |live| {
            assert!(!live[another.index()])
        });
        h.collect(&[ancestor]);
        assert_eq!(h.get(parent, k), Ok(child));
        assert_eq!(
            h.text(h.get(child, k).unwrap()).as_ref(),
            "created in a later batch"
        );
        h.define(parent, k, V::U);
        h.collect(&[ancestor]);
        assert!(!h.pool.borrow().gc.live[child.index()]);
    }

    #[test]
    fn weak_tables_drop_dead_young_keys_before_reuse() {
        let h = Heap::new();
        let table = h.collection_new("WeakMap", &[]).unwrap();
        let saved = h.object(&[]);
        h.collect(&[table, saved]);
        let old_value = h.object(&[]);
        let young_key = h.object(&[]);
        let young_value = h.object(&[]);
        h.collection_call(table, "set", &[saved, old_value])
            .unwrap();
        h.collection_call(table, "set", &[young_key, young_value])
            .unwrap();
        h.collect_roots(vec![table, saved], false, |live| {
            assert!(live[old_value.index()]);
            assert!(!live[young_key.index()]);
            assert!(!live[young_value.index()]);
        });
        assert_eq!(h.collection_len(table), 1);
        assert_eq!(h.map_value(table, saved), old_value);
        h.collect(&[table]);
        assert_eq!(h.collection_len(table), 0);
    }
}
