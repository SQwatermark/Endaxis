//! 正式战斗运行时使用的集合。堆借用不跨越回调，回调可以重新进入同一个集合。
use super::heap::ValueMap;
use super::*;

#[derive(Clone)]
pub(super) enum Collection {
    Array(Vec<V>),
    Table(Box<Table>),
    Iter(LocalIter),
}

#[derive(Clone, Copy)]
pub(super) struct LocalIter {
    source: V,
    kind: IterKind,
    next: usize,
}

#[derive(Clone, Copy)]
enum IterKind {
    Key,
    Value,
    Entry,
    Existing,
}

#[derive(Clone)]
struct Slot {
    key: V,
    value: V,
    order: usize,
}

/// 顺序与查找分开维护。游标记插入序号，删除、重插、clear 和压缩均不重用原序号。
#[derive(Clone)]
pub(super) struct Table {
    set: bool,
    weak: bool,
    slots: Vec<Slot>,
    index: ValueMap<usize>,
    len: usize,
    next: usize,
}

fn key(v: V) -> V {
    // SameValueZero。即使保留了 -0，Map 与 Set 的枚举结果仍应为 +0。
    if v.is_num() && v.number() == 0.0 {
        V::num(0.0)
    } else {
        v
    }
}

fn value(v: V) -> V {
    if v == V::HOLE {
        V::U
    } else {
        v
    }
}

impl Table {
    fn new(set: bool, weak: bool) -> Self {
        Self {
            set,
            weak,
            slots: Vec::new(),
            index: ValueMap::default(),
            len: 0,
            next: 0,
        }
    }

    fn locate(&self, k: V) -> Option<usize> {
        if self.index.is_empty() {
            self.slots.iter().position(|s| s.key == k)
        } else {
            self.index.get(&k).copied()
        }
    }

    fn insert(&mut self, k: V, v: V) {
        if let Some(i) = self.locate(k) {
            self.slots[i].value = v;
            return;
        }
        if !self.index.is_empty() {
            self.index.insert(k, self.slots.len());
        }
        self.slots.push(Slot {
            key: k,
            value: v,
            order: self.next,
        });
        self.next += 1;
        self.len += 1;
        // 多数技能和事件的表很短，无需额外分配哈希桶。
        if self.len > 8 && self.index.is_empty() {
            self.reindex();
        }
    }

    fn remove(&mut self, k: V) -> bool {
        let Some(i) = self.locate(k) else {
            return false;
        };
        self.index.remove(&k);
        self.slots[i].key = V::HOLE;
        self.slots[i].value = V::HOLE;
        self.len -= 1;
        if self.len == 0 {
            self.slots.clear();
        } else if self.slots.len() > 2 * self.len {
            self.slots.retain(|s| s.key != V::HOLE);
            self.reindex();
        }
        true
    }

    fn reindex(&mut self) {
        self.index.clear();
        if self.len > 8 {
            for (i, slot) in self.slots.iter().enumerate() {
                if slot.key != V::HOLE {
                    self.index.insert(slot.key, i);
                }
            }
        }
    }

    fn pair(&self, next: usize) -> Option<(usize, V, V)> {
        if next >= self.next {
            return None;
        }
        let start = if self.next == self.slots.len() {
            next
        } else {
            self.slots.partition_point(|s| s.order < next)
        };
        self.slots[start..]
            .iter()
            .find(|s| s.key != V::HOLE)
            .map(|s| (s.order + 1, s.key, s.value))
    }

    fn entries(&self) -> impl Iterator<Item = (V, V)> + '_ {
        self.slots
            .iter()
            .filter(|s| s.key != V::HOLE)
            .map(|s| (s.key, s.value))
    }
}

impl Collection {
    pub(super) fn table_from(
        set: bool,
        len: usize,
        mut read: impl FnMut() -> R,
    ) -> Result<Self, V> {
        let mut table = Table::new(set, false);
        table.slots.reserve_exact(len);
        for _ in 0..len {
            let k = key(read()?);
            table.insert(k, if set { k } else { read()? });
        }
        Ok(Self::Table(Box::new(table)))
    }

    pub(super) fn remap(&mut self, mut copy: impl FnMut(V) -> R) -> Result<(), V> {
        match self {
            Self::Array(rows) => {
                for v in rows {
                    *v = copy(*v)?;
                }
            }
            Self::Table(t) => {
                let mut keys_changed = false;
                for entry in &mut t.slots {
                    keys_changed |= entry.key.is_ref();
                    entry.key = copy(entry.key)?;
                    entry.value = if t.set { entry.key } else { copy(entry.value)? };
                }
                if keys_changed {
                    t.reindex();
                }
            }
            Self::Iter(_) => unreachable!("iterator in checkpoint"),
        }
        Ok(())
    }

    pub(super) fn cloneable(&self) -> bool {
        match self {
            Self::Array(_) => true,
            Self::Table(t) => !t.weak,
            Self::Iter(_) => false,
        }
    }

    pub(super) fn trace(&self, mut visit: impl FnMut(V)) {
        match self {
            Self::Array(v) => {
                for &x in v {
                    if x != V::HOLE {
                        visit(x);
                    }
                }
            }
            Self::Table(t) if !t.weak => {
                for (k, v) in t.entries() {
                    visit(k);
                    if !t.set {
                        visit(v);
                    }
                }
            }
            Self::Table(_) => {}
            Self::Iter(cursor) => visit(cursor.source),
        }
    }

    pub(super) fn weak_pairs(&self, mut visit: impl FnMut(V, V)) {
        if let Self::Table(t) = self {
            if t.weak && !t.set {
                for (k, v) in t.entries() {
                    visit(k, v);
                }
            }
        }
    }

    pub(super) fn retain_live(&mut self, live: impl Fn(V) -> bool) {
        if let Self::Table(t) = self {
            if t.weak {
                let before = t.slots.len();
                t.slots.retain(|s| s.key != V::HOLE && live(s.key));
                if before != t.slots.len() {
                    t.len = t.slots.len();
                    t.reindex();
                }
            }
        }
    }
}

impl Heap {
    #[inline]
    pub(super) fn checked_size(&self, o: V, array: bool) -> Option<V> {
        if !o.is_ref() {
            return None;
        }
        self.read(o, |d| match d {
            Data::Collection(Collection::Array(a)) if array => Some(V::num(a.len() as f64)),
            Data::Collection(Collection::Table(t)) if !array && !t.weak => {
                Some(V::num(t.len as f64))
            }
            _ => None,
        })
    }
    /// 与依次执行 target.set 相同。保留已存在键的顺序和活动迭代器的位置。
    pub(super) fn copy_map_into(&self, target: V, source: V) -> Result<(), V> {
        if target == source {
            return Ok(());
        }
        if target.is_ref()
            && source.is_ref()
            && self.copy_from(target, source, |to, from| {
                let (
                    Data::Collection(Collection::Table(dst)),
                    Data::Collection(Collection::Table(src)),
                ) = (to, from)
                else {
                    return false;
                };
                if dst.weak || src.weak || dst.set || src.set {
                    return false;
                }
                if dst.len == 0 && src.slots.len() == src.len {
                    dst.slots.clone_from(&src.slots);
                    dst.index.clone_from(&src.index);
                    for (order, item) in dst.slots.iter_mut().enumerate() {
                        item.order = dst.next + order;
                    }
                    dst.next += src.len;
                    dst.len = src.len;
                } else {
                    for item in &src.slots {
                        if item.key != V::HOLE {
                            dst.insert(item.key, item.value);
                        }
                    }
                }
                true
            })
        {
            Ok(())
        } else {
            Err(self.error("Expected two maps for attribute copy"))
        }
    }
    // 不改变键或登记顺序，便于原地推进已登记的计时器。
    pub(super) fn update_map_values(&self, map: V, mut update: impl FnMut(V) -> V) {
        self.write(map, |data| {
            let Data::Collection(Collection::Table(table)) = data else {
                unreachable!("map state")
            };
            for slot in &mut table.slots {
                if slot.key != V::HOLE {
                    slot.value = update(slot.value);
                }
            }
        })
    }

    pub(super) fn map_value(&self, map: V, key_value: V) -> V {
        self.map_entry(map, key_value).unwrap_or(V::U)
    }

    pub(crate) fn map_entry(&self, map: V, key_value: V) -> Option<V> {
        self.read(map, |d| match d {
            Data::Collection(Collection::Table(t)) => {
                t.locate(key(key_value)).map(|i| t.slots[i].value)
            }
            _ => None,
        })
    }

    pub(super) fn array(&self, items: Vec<V>) -> V {
        self.alloc(Data::Collection(Collection::Array(items)))
    }

    pub(super) fn collection_name(&self, o: V) -> &'static str {
        if !o.is_ref() {
            return "";
        }
        self.read(o, |d| match d {
            Data::Collection(Collection::Array(_)) => "Array",
            Data::Collection(Collection::Iter(_)) | Data::Generator(_) => "Iterator",
            Data::Collection(Collection::Table(t)) => match (t.weak, t.set) {
                (false, false) => "Map",
                (false, true) => "Set",
                (true, false) => "WeakMap",
                (true, true) => "WeakSet",
            },
            _ => "",
        })
    }

    pub(super) fn collection_len(&self, o: V) -> usize {
        self.read(o, |d| match d {
            Data::Collection(Collection::Array(a)) => a.len(),
            Data::Collection(Collection::Table(t)) => t.len,
            _ => 0,
        })
    }

    pub(super) fn collection_entries(&self, o: V) -> Vec<(V, V)> {
        self.read(o, |d| match d {
            Data::Collection(Collection::Table(t)) => t.entries().collect(),
            _ => Vec::new(),
        })
    }

    pub(super) fn array_values(&self, o: V) -> Vec<V> {
        self.read(o, |d| match d {
            Data::Collection(Collection::Array(a)) => a.clone(),
            _ => Vec::new(),
        })
    }

    fn raw_element(&self, o: V, i: usize) -> V {
        self.read(o, |d| match d {
            Data::Collection(Collection::Array(a)) => a.get(i).copied().unwrap_or(V::HOLE),
            _ => V::HOLE,
        })
    }

    pub(super) fn array_has(&self, o: V, i: usize) -> bool {
        self.raw_element(o, i) != V::HOLE
    }

    pub(super) fn array_get(&self, o: V, i: usize) -> V {
        value(self.raw_element(o, i))
    }

    pub(super) fn array_set(&self, o: V, i: usize, v: V) -> R {
        let ok = self.write(o, |d| {
            let Data::Collection(Collection::Array(a)) = d else {
                return false;
            };
            if i >= a.len() {
                if v == V::HOLE {
                    return true;
                }
                if i >= u32::MAX as usize || a.try_reserve(i + 1 - a.len()).is_err() {
                    return false;
                }
                a.resize(i + 1, V::HOLE);
            }
            a[i] = v;
            true
        });
        if ok {
            Ok(v)
        } else {
            Err(self.error("Invalid array index"))
        }
    }

    pub(super) fn array_resize(&self, o: V, len: usize) -> R {
        let ok = self.write(o, |d| {
            let Data::Collection(Collection::Array(a)) = d else {
                return false;
            };
            if len > u32::MAX as usize || a.try_reserve(len.saturating_sub(a.len())).is_err() {
                return false;
            }
            a.resize(len, V::HOLE);
            true
        });
        if ok {
            Ok(V::num(len as f64))
        } else {
            Err(self.error("Invalid array length"))
        }
    }

    pub(super) fn collection_new(&self, name: &str, args: &[V]) -> R {
        let first = arg(args, 0);
        let mut table = match name {
            "Array" => {
                if args.len() != 1 || !first.is_num() {
                    return Ok(self.array(args.to_vec()));
                }
                let n = first.number();
                if n != (n as u32) as f64 {
                    return Err(self.error("Invalid array length"));
                }
                let out = self.array(Vec::new());
                self.array_resize(out, n as usize)?;
                return Ok(out);
            }
            "Map" => Table::new(false, false),
            "WeakMap" => Table::new(false, true),
            "Set" => Table::new(true, false),
            "WeakSet" => Table::new(true, true),
            _ => return Err(self.error("Unknown collection constructor")),
        };
        if !first.is_nullish() {
            let mut it = self.local_iter(first)?;
            while let Some(item) = self.local_next(&mut it)? {
                let (k, v) = if table.set {
                    (key(item), key(item))
                } else if self.collection_name(item) == "Array" {
                    (key(self.array_get(item, 0)), self.array_get(item, 1))
                } else if item.is_ref() {
                    (
                        key(self.get(item, self.str("0"))?),
                        self.get(item, self.str("1"))?,
                    )
                } else {
                    return Err(self.error("Iterator value is not a map entry"));
                };
                if table.weak && !k.is_ref() {
                    return Err(self.error("Invalid weak collection key"));
                }
                table.insert(k, v);
            }
        }
        Ok(self.alloc(Data::Collection(Collection::Table(Box::new(table)))))
    }

    pub(super) fn collection_call(&self, o: V, name: &str, args: &[V]) -> R {
        if name == "Array.isArray" {
            return Ok(V::bool(self.collection_name(arg(args, 0)) == "Array"));
        }
        if name == "Array.from" {
            return self.array_from(args);
        }
        let kind = self.collection_name(o);
        match (kind, name) {
            ("Iterator", "next") => {
                let next = self.iter_next(o)?;
                Ok(self.object(&[
                    (self.str("value"), next.unwrap_or(V::U)),
                    (self.str("done"), V::bool(next.is_none())),
                ]))
            }
            ("Array" | "Map" | "Set", "keys") => Ok(self.make_iter(o, IterKind::Key)),
            ("Array" | "Map" | "Set", "values") => Ok(self.make_iter(o, IterKind::Value)),
            ("Array" | "Map" | "Set", "entries") => Ok(self.make_iter(o, IterKind::Entry)),
            ("Array", _) => self.array_call(o, name, args),
            ("Map" | "WeakMap" | "Set" | "WeakSet", _) => self.table_call(o, name, args),
            _ => Err(self.error(&format!("Unsupported {kind}.{name}"))),
        }
    }

    pub(super) fn table_call(&self, o: V, name: &str, args: &[V]) -> R {
        let k = key(arg(args, 0));
        if name == "forEach" {
            let mut pos = 0;
            // 保留游标而非借用表或复制表。回调可以删除尚未访问的项或追加新项。
            while let Some((next, key, val)) = self.iter_pair(o, pos) {
                pos = next;
                self.call(k, arg(args, 1), &[val, key, o])?;
            }
            return Ok(V::U);
        }
        if name == "get" || name == "has" {
            return Ok(self.read(o, |d| {
                let Data::Collection(Collection::Table(t)) = d else {
                    unreachable!()
                };
                let idx = t.locate(k);
                if name == "has" {
                    V::bool(idx.is_some())
                } else {
                    idx.map_or(V::U, |i| t.slots[i].value)
                }
            }));
        }
        let result = self.write(o, |d| {
            let Data::Collection(Collection::Table(t)) = d else {
                unreachable!()
            };
            match name {
                "set" | "add" if t.weak && !k.is_ref() => None,
                "set" if !t.set => {
                    t.insert(k, arg(args, 1));
                    Some(o)
                }
                "add" if t.set => {
                    t.insert(k, k);
                    Some(o)
                }
                "delete" => Some(V::bool(t.remove(k))),
                "clear" if !t.weak => {
                    t.slots.clear();
                    t.index.clear();
                    t.len = 0;
                    Some(V::U)
                }
                _ => None,
            }
        });
        result.ok_or_else(|| self.error(&format!("Invalid collection call: {name}")))
    }

    fn make_iter(&self, source: V, kind: IterKind) -> V {
        self.alloc(Data::Collection(Collection::Iter(LocalIter {
            source,
            kind,
            next: 0,
        })))
    }

    pub(super) fn iter(&self, source: V) -> R {
        let cursor = self.local_iter(source)?;
        if matches!(cursor.kind, IterKind::Existing) {
            return Ok(source);
        }
        Ok(self.alloc(Data::Collection(Collection::Iter(cursor))))
    }

    // 普通 for-of 的游标只在当前栈帧中使用。显式迭代器与生成器才需要保留共享进度。
    pub(super) fn local_iter(&self, source: V) -> Result<LocalIter, V> {
        let source = if source.is_str() {
            self.array(self.items(source)?)
        } else {
            source
        };
        let kind = match self.collection_name(source) {
            "Array" | "Set" => IterKind::Value,
            "Map" => IterKind::Entry,
            "Iterator" => IterKind::Existing,
            _ => return Err(self.error("Value is not iterable")),
        };
        Ok(LocalIter {
            source,
            kind,
            next: 0,
        })
    }

    fn iter_pair(&self, source: V, pos: usize) -> Option<(usize, V, V)> {
        self.read(source, |d| match d {
            Data::Collection(Collection::Array(a)) => {
                a.get(pos).map(|&v| (pos + 1, V::num(pos as f64), value(v)))
            }
            Data::Collection(Collection::Table(t)) if !t.weak => t.pair(pos),
            _ => None,
        })
    }

    pub(super) fn local_next(&self, cursor: &mut LocalIter) -> Result<Option<V>, V> {
        if cursor.source == V::U {
            return Ok(None);
        }
        if matches!(cursor.kind, IterKind::Existing) {
            return self.iter_next(cursor.source);
        }
        let Some((n, k, v)) = self.iter_pair(cursor.source, cursor.next) else {
            // 返回过 done 的迭代器不因后续追加而重新生效。
            cursor.source = V::U;
            return Ok(None);
        };
        cursor.next = n;
        Ok(Some(match cursor.kind {
            IterKind::Key => k,
            IterKind::Value => v,
            IterKind::Entry => self.array(vec![k, v]),
            IterKind::Existing => unreachable!(),
        }))
    }

    // for (const [key, value] of map) 直接取出这一项。遍历中删除、重插仍使用相同的游标规则。
    pub(super) fn local_pair(&self, cursor: &mut LocalIter) -> Result<Option<(V, V)>, V> {
        if matches!(cursor.kind, IterKind::Entry) {
            if cursor.source == V::U {
                return Ok(None);
            }
            let Some((next, key, value)) = self.iter_pair(cursor.source, cursor.next) else {
                cursor.source = V::U;
                return Ok(None);
            };
            cursor.next = next;
            return Ok(Some((key, value)));
        }
        let Some(item) = self.local_next(cursor)? else {
            return Ok(None);
        };
        if item.is_ref() {
            if let Some(pair) = self.read(item, |d| match d {
                Data::Collection(Collection::Array(a)) => {
                    Some((value(arg(a, 0)), value(arg(a, 1))))
                }
                _ => None,
            }) {
                return Ok(Some(pair));
            }
        }
        let mut values = self.local_iter(item)?;
        let first = self.local_next(&mut values)?.unwrap_or(V::U);
        let second = self.local_next(&mut values)?.unwrap_or(V::U);
        Ok(Some((first, second)))
    }

    pub(super) fn iter_next(&self, iterator: V) -> Result<Option<V>, V> {
        let state = self.read(iterator, |d| match d {
            Data::Collection(Collection::Iter(cursor)) => Ok(*cursor),
            Data::Generator(next) => Err(Some(*next)),
            _ => Err(None),
        });
        match state {
            Ok(mut cursor) => {
                let result = self.local_next(&mut cursor)?;
                self.write(iterator, |data| {
                    *data = Data::Collection(Collection::Iter(cursor))
                });
                Ok(result)
            }
            Err(Some(next)) => {
                let result = self.call(next, V::U, &[])?;
                Ok((result != V::HOLE).then_some(result))
            }
            Err(None) => Err(self.error("Expected an iterator")),
        }
    }

    pub(super) fn items(&self, source: V) -> Result<Vec<V>, V> {
        if source.is_str() {
            return Ok(self
                .text(source)
                .chars()
                .map(|ch| self.str(ch.encode_utf8(&mut [0; 4])))
                .collect());
        }
        if self.collection_name(source) == "Array" {
            let mut items = self.array_values(source);
            for item in &mut items {
                *item = value(*item);
            }
            return Ok(items);
        }
        let mut it = self.local_iter(source)?;
        let mut out = Vec::new();
        while let Some(item) = self.local_next(&mut it)? {
            out.push(item);
        }
        Ok(out)
    }

    fn array_from(&self, args: &[V]) -> R {
        let source = arg(args, 0);
        if source.is_nullish() {
            return Err(self.error("Array.from requires a source"));
        }
        let callback = arg(args, 1);
        let mut out = Vec::new();
        let mut append = |item: V| -> Result<(), V> {
            let mapped = if callback == V::U {
                item
            } else {
                self.call(callback, arg(args, 2), &[item, V::num(out.len() as f64)])?
            };
            out.push(mapped);
            Ok(())
        };
        if source.is_str()
            || matches!(
                self.collection_name(source),
                "Array" | "Set" | "Map" | "Iterator"
            )
        {
            let mut it = self.local_iter(source)?;
            while let Some(item) = self.local_next(&mut it)? {
                append(item)?;
            }
        } else {
            // Array.from({ length }, mapper) 走类数组分支，开始时只读取一次长度。
            let len = self
                .num(self.get(source, self.str("length"))?)
                .max(0.0)
                .trunc();
            if len > u32::MAX as f64 {
                return Err(self.error("Invalid array length"));
            }
            for i in 0..len as usize {
                append(self.get(source, V::num(i as f64))?)?;
            }
        }
        Ok(self.array(out))
    }

    pub(super) fn array_call(&self, o: V, name: &str, args: &[V]) -> R {
        let len = self.collection_len(o);
        let first = arg(args, 0);
        match name {
            "map" | "filter" | "some" | "every" | "forEach" | "reduce" | "flatMap" | "find"
            | "findIndex" | "findLast" => {
                self.visit_array(o, name, args.get(1).copied(), |this, items| {
                    self.call(first, this, items)
                })
            }
            "includes" | "indexOf" => {
                let from = self.relative_index(arg(args, 1), len, 0);
                Ok(self.read(o, |d| {
                    let Data::Collection(Collection::Array(a)) = d else {
                        unreachable!()
                    };
                    if name == "includes" {
                        V::bool(a[from..].iter().any(|&v| key(value(v)) == key(first)))
                    } else {
                        let at = a[from..].iter().position(|&v| {
                            v != V::HOLE
                                && !(v.is_num() && v.number().is_nan())
                                && key(v) == key(first)
                        });
                        V::num(at.map_or(-1.0, |i| (i + from) as f64))
                    }
                }))
            }
            "at" => {
                let n = self.num(first);
                let i = if n.is_nan() { 0.0 } else { n.trunc() };
                let start = if i < 0.0 { i + len as f64 } else { i };
                if start < 0.0 || start >= len as f64 {
                    Ok(V::U)
                } else {
                    Ok(self.array_get(o, start as usize))
                }
            }
            "push" => {
                let size = self.write(o, |d| {
                    let Data::Collection(Collection::Array(a)) = d else {
                        unreachable!()
                    };
                    a.extend_from_slice(args);
                    a.len()
                });
                Ok(V::num(size as f64))
            }
            "pop" | "shift" => Ok(self.write(o, |d| {
                let Data::Collection(Collection::Array(a)) = d else {
                    unreachable!()
                };
                if a.is_empty() {
                    V::U
                } else if name == "shift" {
                    value(a.remove(0))
                } else {
                    value(a.pop().unwrap())
                }
            })),
            "splice" => {
                let start = self.relative_index(first, len, 0);
                let remove = match args.len() {
                    0 => 0,
                    1 => len - start,
                    _ => (self.num(args[1]) as usize).min(len - start),
                };
                let inserted = args.get(2..).unwrap_or_default();
                let removed = self.write(o, |d| {
                    let Data::Collection(Collection::Array(a)) = d else {
                        unreachable!()
                    };
                    a.splice(start..start + remove, inserted.iter().copied())
                        .collect()
                });
                Ok(self.array(removed))
            }
            "slice" => {
                let start = self.relative_index(first, len, 0);
                let end = self.relative_index(arg(args, 1), len, len).max(start);
                let sliced = self.read(o, |d| {
                    let Data::Collection(Collection::Array(a)) = d else {
                        unreachable!()
                    };
                    a[start..end].to_vec()
                });
                Ok(self.array(sliced))
            }
            "concat" => {
                let mut out = self.array_values(o);
                for &item in args {
                    if self.collection_name(item) == "Array" {
                        out.extend(self.array_values(item));
                    } else {
                        out.push(item);
                    }
                }
                Ok(self.array(out))
            }
            "join" => {
                let separator = if first == V::U {
                    ",".to_owned()
                } else {
                    self.string(first)
                };
                let mut out = String::new();
                for i in 0..len {
                    if i != 0 {
                        out.push_str(&separator);
                    }
                    let item = self.array_get(o, i);
                    if !item.is_nullish() {
                        out.push_str(&self.string(item));
                    }
                }
                Ok(self.str(&out))
            }
            "reverse" => {
                self.write(o, |d| {
                    let Data::Collection(Collection::Array(a)) = d else {
                        unreachable!()
                    };
                    a.reverse();
                });
                Ok(o)
            }
            "sort" => self.array_sort(o, first),
            "flat" => {
                let depth = if first == V::U {
                    1
                } else {
                    self.num(first) as usize
                };
                let mut out = Vec::new();
                self.flatten(o, depth, &mut out);
                Ok(self.array(out))
            }
            _ => Err(self.error(&format!("Unsupported Array.{name}"))),
        }
    }

    fn relative_index(&self, v: V, len: usize, fallback: usize) -> usize {
        if v == V::U {
            return fallback;
        }
        let index = self.num(v).trunc();
        if index < 0.0 {
            len.saturating_sub(-index as usize)
        } else {
            (index as usize).min(len)
        }
    }

    fn flatten(&self, source: V, depth: usize, out: &mut Vec<V>) {
        for v in self.array_values(source) {
            if v == V::HOLE {
                continue;
            }
            if depth > 0 && self.collection_name(v) == "Array" {
                self.flatten(v, depth - 1, out);
            } else {
                out.push(v);
            }
        }
    }

    #[inline]
    pub(super) fn visit_array(
        &self,
        o: V,
        name: &str,
        initial: Option<V>,
        visit: impl Fn(V, &[V]) -> R,
    ) -> R {
        let len = self.collection_len(o);
        let this = initial.unwrap_or(V::U);
        let mut out = if name == "map" {
            Vec::with_capacity(len)
        } else {
            Vec::new()
        };
        let mut acc = initial;
        let visit_holes = matches!(name, "find" | "findIndex" | "findLast");
        // 数组方法固定初始长度，每次回调前重新取值。回调删除或覆盖下一项应立即生效。
        for j in 0..len {
            let i = if name == "findLast" { len - 1 - j } else { j };
            let raw = self.raw_element(o, i);
            if raw == V::HOLE && !visit_holes {
                if name == "map" {
                    out.push(V::HOLE);
                }
                continue;
            }
            let v = value(raw);
            let index = V::num(i as f64);
            if name == "reduce" {
                acc = Some(if let Some(prev) = acc {
                    visit(V::U, &[prev, v, index, o])?
                } else {
                    v
                });
                continue;
            }
            let result = visit(this, &[v, index, o])?;
            match name {
                "map" => out.push(result),
                "flatMap" if self.collection_name(result) == "Array" => {
                    self.flatten(result, 0, &mut out)
                }
                "flatMap" => out.push(result),
                "filter" if self.truth(result) => out.push(v),
                "some" if self.truth(result) => return Ok(V::T),
                "every" if !self.truth(result) => return Ok(V::F),
                "find" | "findLast" if self.truth(result) => return Ok(v),
                "findIndex" if self.truth(result) => return Ok(index),
                _ => {}
            }
        }
        match name {
            "map" | "filter" | "flatMap" => Ok(self.array(out)),
            "reduce" => {
                acc.ok_or_else(|| self.error("Reduce of empty array without initial value"))
            }
            "some" => Ok(V::F),
            "every" => Ok(V::T),
            "findIndex" => Ok(V::num(-1.0)),
            _ => Ok(V::U),
        }
    }

    fn array_sort(&self, o: V, comparator: V) -> R {
        use std::cmp::Ordering;
        let mut data = self.array_values(o);
        let len = data.len();
        let mut undefined = 0;
        data.retain(|&v| {
            if v == V::U {
                undefined += 1;
            }
            v != V::U && v != V::HOLE
        });
        // 稳定排序原有的有效值。undefined 排在其后，空洞最后，二者都不交给比较函数。
        let mut failure = None;
        data.sort_by(|&a, &b| {
            if failure.is_some() {
                return Ordering::Equal;
            }
            if comparator == V::U {
                return self
                    .string(a)
                    .encode_utf16()
                    .cmp(self.string(b).encode_utf16());
            }
            match self.call(comparator, V::U, &[a, b]) {
                Ok(result) => self
                    .num(result)
                    .partial_cmp(&0.0)
                    .unwrap_or(Ordering::Equal),
                Err(err) => {
                    failure = Some(err);
                    Ordering::Equal
                }
            }
        });
        if let Some(err) = failure {
            return Err(err);
        }
        let present = data.len() + undefined;
        self.write(o, |d| {
            let Data::Collection(Collection::Array(a)) = d else {
                unreachable!()
            };
            if a.len() < present {
                a.resize(present, V::HOLE);
            }
            a[..data.len()].copy_from_slice(&data);
            a[data.len()..present].fill(V::U);
            let end = a.len().min(len);
            a[present..end].fill(V::HOLE);
        });
        Ok(o)
    }
}
