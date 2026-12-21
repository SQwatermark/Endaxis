//! 成员和闭包。有用户代码参与的读写先退出堆借用，再调用编译后的函数。
use super::heap::Fields;
use super::*;

#[derive(Copy, Clone)]
enum Enumeration<'a> {
    Keys,
    KeysAndSymbols,
    Entries,
    CopyExcept(&'a [V]),
}

// 普通字符串键在复制和输出时顺序相同，可直接借用。其余交给 enumerable 处理排序与 getter。
pub(super) enum DirectFields<'a> {
    Dynamic(&'a [(V, V)]),
    Fixed(u16, &'a [V]),
}

impl heap::Object {
    pub(super) fn direct_fields(&self, h: &Heap) -> Option<DirectFields<'_>> {
        if self.descriptors {
            return None;
        }
        match &self.data {
            Data::Plain(fields)
                if fields.entries().iter().all(|&(key, _)| {
                    key.is_str() && !matches!(h.text(key).as_bytes().first(), Some(0 | b'0'..=b'9'))
                }) =>
            {
                Some(DirectFields::Dynamic(fields.entries()))
            }
            Data::Record(id, values)
                if generated::DIRECT_FIELDS[*id as usize] && self.fields().is_empty() =>
            {
                Some(DirectFields::Fixed(*id, values))
            }
            _ => None,
        }
    }
}

pub(super) const ARRAY_RECEIVER: u16 = u16::MAX;
pub(super) const TABLE_RECEIVER: u16 = u16::MAX - 1;

/// 已经求值的回调保留所属实例和捕获变量。调用中可以重入，不能跨调用借用对象池。
#[derive(Clone, Copy)]
pub(super) struct Callback {
    method: Method,
    function: V,
    receiver: V,
}

impl Callback {
    #[inline]
    pub fn invoke(self, heap: &Heap, args: &[V]) -> R {
        match self.method {
            Method::Compiled(body) => body(heap, self.function, self.receiver, args),
            method => method.invoke(heap, self.receiver, args),
        }
    }

    pub fn trace(self, mut visit: impl FnMut(V)) {
        visit(self.function);
        visit(self.receiver);
    }
}

#[derive(Clone, Copy)]
pub(super) enum Method {
    Compiled(heap::Code),
    Collection(&'static str),
    Dynamic(V),
}
impl Method {
    #[inline]
    pub fn bind(self, heap: &Heap, receiver: V) -> Callback {
        match self {
            Self::Dynamic(function) => heap.bind_callback(function, receiver),
            method => Callback {
                method,
                function: V::U,
                receiver,
            },
        }
    }

    pub fn is_nullish(&self) -> bool {
        matches!(self, Self::Dynamic(value) if value.is_nullish())
    }
    pub fn truth(&self, heap: &Heap) -> bool {
        match self {
            Self::Dynamic(value) => heap.truth(*value),
            _ => true,
        }
    }

    #[track_caller]
    pub fn invoke(self, h: &Heap, receiver: V, args: &[V]) -> R {
        match self {
            Method::Compiled(body) => body(h, V::U, receiver, args),
            Method::Collection("get") => Ok(h.map_value(receiver, arg(args, 0))),
            Method::Collection(name) => h.collection_call(receiver, name, args),
            Method::Dynamic(f) => h.call(f, receiver, args),
        }
    }
}

impl Heap {
    pub fn bind_callback(&self, function: V, receiver: V) -> Callback {
        if function.is_ref() {
            if let Some(callback) = self.read(function, |data| match *data {
                Data::Function(body, _, bound) => Some(Callback {
                    method: Method::Compiled(body),
                    function,
                    receiver: if bound == V::HOLE { receiver } else { bound },
                }),
                _ => None,
            }) {
                return callback;
            }
        }
        Callback {
            method: Method::Dynamic(function),
            function,
            receiver,
        }
    }

    // 自有属性可能遮蔽原型方法。只有普通实例才参与静态分派。
    #[inline]
    pub fn receiver_type(&self, o: V, key: V) -> u16 {
        if !o.is_ref() {
            return 0;
        }
        self.inspect(o, |x| {
            if x.field(key).is_some() {
                return 0;
            }
            match x.data {
                Data::Record(id, _) => id,
                Data::Collection(Collection::Array(_)) => ARRAY_RECEIVER,
                Data::Collection(Collection::Table(_)) => TABLE_RECEIVER,
                _ => 0,
            }
        })
    }
    pub fn object(&self, fields: &[(V, V)]) -> V {
        let mut object = Fields::with_capacity(fields.len());
        for &(k, v) in fields {
            object.insert(k, v);
        }
        self.alloc(Data::Plain(object))
    }
    fn put_fields(&self, o: V, fields: &[(V, V)]) {
        if fields.is_empty() {
            return;
        }
        self.change(o, |x| {
            for &(k, v) in fields {
                x.put(k, v);
            }
        })
    }
    pub fn null_object(&self) -> V {
        let o = self.object(&[]);
        self.change(o, |x| x.prototype = V::NULL);
        o
    }
    pub fn is_null_object(&self, o: V) -> bool {
        o.is_ref() && self.inspect(o, |x| x.prototype == V::NULL)
    }
    pub fn class(&self, base: V, constructor: V, layout: u16) -> V {
        let prototype = self.object(&[]);
        self.change(prototype, |x| x.instance_layout = layout);
        if base.is_ref() {
            let parent = self.prototype(base);
            self.change(prototype, |x| x.prototype = parent);
            self.change(constructor, |x| x.prototype = base);
        }
        self.define(constructor, self.str("prototype"), prototype);
        constructor
    }
    pub fn prototype(&self, o: V) -> V {
        self.own(o, self.str("prototype")).unwrap_or(V::U)
    }
    pub fn method(&self, o: V, k: V, f: V, kind: &str) {
        if kind == "get" || kind == "set" {
            let prev = self.own(o, k);
            let (a, b) = prev.and_then(|v| self.accessor(v)).unwrap_or((V::U, V::U));
            let pair = if kind == "get" {
                Data::Accessor(f, b)
            } else {
                Data::Accessor(a, f)
            };
            self.change(o, |x| x.descriptors = true);
            self.define(o, k, self.alloc(pair))
        } else {
            self.define(o, k, f)
        }
    }
    fn accessor(&self, v: V) -> Option<(V, V)> {
        if !v.is_ref() {
            return None;
        }
        self.read(v, |d| match d {
            Data::Accessor(g, s) => Some((*g, *s)),
            _ => None,
        })
    }
    fn property_value(&self, receiver: V, field: V) -> R {
        match self.accessor(field) {
            Some((getter, _)) if getter != V::U => self.call(getter, receiver, &[]),
            Some(_) => Ok(V::U),
            None => Ok(field),
        }
    }
    pub fn construct(&self, f: V, args: &[V]) -> R {
        if !self.is_function(f) {
            return Err(self.error("Cannot construct a non-function"));
        }
        let proto = self.prototype(f);
        let instance = self.from_prototype(proto);
        let result = self.call(f, instance, args)?;
        Ok(if result.is_ref() { result } else { instance })
    }
    pub fn from_prototype(&self, proto: V) -> V {
        let layout = if proto.is_ref() {
            self.inspect(proto, |x| x.instance_layout)
        } else {
            0
        };
        let instance = if layout == 0 {
            self.object(&[])
        } else {
            self.alloc(Data::Record(
                layout,
                heap::Slots::filled(V::HOLE, generated::LAYOUTS[layout as usize].len()),
            ))
        };
        self.change(instance, |x| x.prototype = proto);
        instance
    }
    #[track_caller]
    pub fn call(&self, f: V, receiver: V, args: &[V]) -> R {
        enum Target {
            Native(&'static str),
            Function(heap::Code, V),
            Bound(V, V),
            Missing,
        }
        let target = if f.is_ref() {
            self.read(f, |d| match *d {
                Data::Function(body, _, bound) => Target::Function(body, bound),
                Data::Native(name) => Target::Native(name),
                Data::Bound(func, bound) => Target::Bound(func, bound),
                _ => Target::Missing,
            })
        } else {
            Target::Missing
        };
        match target {
            Target::Native(name) => self.builtin(name, receiver, args),
            Target::Function(body, bound) => body(
                self,
                f,
                if bound == V::HOLE { receiver } else { bound },
                args,
            ),
            Target::Bound(func, bound) => self.call(func, bound, args),
            Target::Missing => Err(self.error(&format!(
                "Value is not callable at {}",
                std::panic::Location::caller()
            ))),
        }
    }
    pub fn instance_of(&self, v: V, f: V) -> bool {
        if !v.is_ref() || !f.is_ref() {
            return false;
        }
        if let Some(name) = self.read(f, |d| {
            if let Data::Native(name) = d {
                Some(*name)
            } else {
                None
            }
        }) {
            return match name {
                "Error" => self.read(v, |d| matches!(d, Data::Error)),
                _ => self.collection_name(v) == name,
            };
        }
        let prototype = self.prototype(f);
        let mut parent = self.inspect(v, |o| o.prototype);
        while parent.is_ref() {
            if parent == prototype {
                return true;
            }
            parent = self.inspect(parent, |o| o.prototype);
        }
        false
    }
    fn property_key(&self, key: V) -> V {
        if key.is_str() || key.is_ref() {
            key
        } else {
            self.str(&self.string(key))
        }
    }
    // 字面量沿用编译时的编号，常用字段可直接读表。
    #[inline]
    fn key_text<T>(&self, k: V, read: impl FnOnce(&str) -> T) -> T {
        debug_assert!(k.is_str());
        match generated::STRINGS.get(k.index()) {
            Some(name) => read(name),
            None => read(&self.text(k)),
        }
    }
    fn index_name(name: &str) -> Option<usize> {
        if !matches!(name.as_bytes().first(), Some(b'0'..=b'9'))
            || name.len() > 1 && name.starts_with('0')
        {
            return None;
        }
        name.parse::<u32>()
            .ok()
            .filter(|&n| n < u32::MAX)
            .map(|n| n as usize)
    }
    fn index_key(&self, k: V) -> Option<usize> {
        if k.is_num() {
            let n = k.number();
            if n >= 0. && n < u32::MAX as f64 && n.trunc() == n {
                return Some(n as usize);
            }
        } else if k.is_str() {
            return self.key_text(k, Self::index_name);
        }
        None
    }
    fn own(&self, o: V, key: V) -> Option<V> {
        self.inspect(o, |object| object.lookup(key))
    }
    fn find(&self, mut o: V, key: V) -> Option<V> {
        while o.is_ref() {
            let (value, parent) = self.inspect(o, |x| (x.lookup(key), x.prototype));
            if value.is_some() {
                return value;
            }
            o = parent;
        }
        None
    }
    fn private_key(&self, key: V) -> bool {
        key.is_str() && self.key_text(key, |s| s.starts_with('\0'))
    }
    pub fn freeze(&self, o: V) -> V {
        if o.is_ref() {
            self.change(o, |x| x.frozen = true);
        }
        o
    }
    pub fn define(&self, o: V, key: V, v: V) {
        let k = self.property_key(key);
        self.change(o, |obj| obj.put(k, v));
    }
    pub fn has_own(&self, o: V, k: V) -> bool {
        if o.is_str() || self.collection_name(o) == "Array" {
            if k == self.str("length") {
                return true;
            }
            if let Some(i) = self.index_key(k) {
                return if o.is_str() {
                    i < self.text(o).encode_utf16().count()
                } else {
                    self.array_has(o, i)
                };
            }
        }
        o.is_ref() && self.own(o, self.property_key(k)).is_some()
    }
    pub fn contains(&self, k: V, o: V) -> bool {
        self.has_own(o, k) || self.find(o, self.property_key(k)).is_some()
    }
    #[track_caller]
    pub fn get(&self, o: V, k: V) -> R {
        if o.is_nullish() {
            return Err(self.error(&format!(
                "Cannot read '{}' of {} at {}",
                self.string(k),
                self.string(o),
                std::panic::Location::caller()
            )));
        }
        if o.is_ref() && k.is_num() {
            if let Some(i) = self.index_key(k) {
                if let Some(v) = self.read(o, |data| match data {
                    Data::Collection(Collection::Array(a)) => {
                        Some(a.get(i).copied().unwrap_or(V::U))
                    }
                    _ => None,
                }) {
                    return Ok(if v == V::HOLE { V::U } else { v });
                }
            }
        }
        if o.is_ref() && k.is_str() {
            if let Some(v) = self.find(o, k) {
                return self.property_value(o, v);
            }
        }
        let collection = self.collection_name(o);
        if collection == "Array" || o.is_str() {
            if let Some(i) = self.index_key(k) {
                return if o.is_str() {
                    Ok(self
                        .text(o)
                        .encode_utf16()
                        .nth(i)
                        .map_or(V::U, |c| self.str(&String::from_utf16_lossy(&[c]))))
                } else {
                    Ok(self.array_get(o, i))
                };
            }
        }
        let key = self.property_key(k);
        if !k.is_str() {
            if let Some(v) = self.find(o, key) {
                return self.property_value(o, v);
            }
        }
        if !key.is_str() {
            return Ok(V::U);
        }
        let name = self.text(key);
        match (collection, name.as_ref()) {
            ("Array", "length") | ("Set" | "Map", "size") => {
                return Ok(V::num(self.collection_len(o) as f64))
            }
            ("", "length") if o.is_str() => {
                return Ok(V::num(self.text(o).encode_utf16().count() as f64))
            }
            _ => {}
        }
        let method = match name.as_ref() {
            "bind" if self.is_function(o) => "bind",
            "call" if self.is_function(o) => "call",
            "test" if o.is_ref() && self.read(o, |d| matches!(d, Data::Regex(..))) => "test",
            "exec" if o.is_ref() && self.read(o, |d| matches!(d, Data::Regex(..))) => "exec",
            "slice" if o.is_str() => "slice",
            "trim" if o.is_str() => "trim",
            "startsWith" if o.is_str() => "startsWith",
            "charCodeAt" if o.is_str() => "charCodeAt",
            "split" if o.is_str() => "split",
            "replace" if o.is_str() => "replace",
            _ if collection != "" => match name.as_ref() {
                "keys" => "keys",
                "values" => "values",
                "entries" => "entries",
                "forEach" => "forEach",
                "next" => "next",
                "push" => "push",
                "pop" => "pop",
                "splice" => "splice",
                "filter" => "filter",
                "map" => "map",
                "slice" => "slice",
                "includes" => "includes",
                "find" => "find",
                "every" => "every",
                "some" => "some",
                "indexOf" => "indexOf",
                "at" => "at",
                "sort" => "sort",
                "reverse" => "reverse",
                "reduce" => "reduce",
                "findIndex" => "findIndex",
                "flatMap" => "flatMap",
                "flat" => "flat",
                "shift" => "shift",
                "join" => "join",
                "concat" => "concat",
                "findLast" => "findLast",
                "has" => "has",
                "add" => "add",
                "delete" => "delete",
                "get" => "get",
                "set" => "set",
                "clear" => "clear",
                _ => return Ok(V::U),
            },
            _ => return Ok(V::U),
        };
        Ok(self.native(method))
    }
    #[track_caller]
    pub fn set(&self, o: V, k: V, v: V) -> R {
        if !o.is_ref() {
            return Err(self.error(&format!(
                "Cannot set property {} at {}",
                self.string(k),
                std::panic::Location::caller()
            )));
        }
        if self.collection_name(o) == "Array" {
            if k == self.str("length") {
                return self.array_resize(o, self.num(v) as usize);
            }
            if let Some(i) = self.index_key(k) {
                return self.array_set(o, i, v);
            }
        }
        let key = self.property_key(k);
        if let Some((_, setter)) = self.find(o, key).and_then(|p| self.accessor(p)) {
            self.call(setter, o, &[v])?;
        } else {
            if self.inspect(o, |object| object.frozen) && !self.private_key(key) {
                return Err(self.error(&format!("Cannot write frozen field {}", self.string(key))));
            }
            let written = self.change(o, |obj| {
                if !state_fields::keys(&obj.data).is_empty() {
                    if state_fields::write(&mut obj.data, key, v) {
                        return true;
                    }
                    if state_fields::keys(&obj.data).contains(&key) {
                        return false;
                    }
                }
                obj.put(key, v);
                true
            });
            if !written {
                return Err(self.error(&format!(
                    "Invalid value for state field '{}'",
                    self.string(key)
                )));
            }
        }
        Ok(v)
    }
    pub fn delete(&self, o: V, k: V) -> bool {
        if self.collection_name(o) == "Array" {
            if let Some(i) = self.index_key(k) {
                return self.array_set(o, i, V::HOLE).is_ok();
            }
        }
        let key = self.property_key(k);
        self.change(o, |obj| {
            if let Some(deleted) = obj.delete_record_key(key) {
                return deleted;
            }
            obj.delete_field(key)
        })
    }
    fn enumerable(&self, o: V, mode: Enumeration<'_>) -> Result<Vec<(V, V)>, V> {
        if o.is_nullish() {
            return Err(self.error("Cannot enumerate null or undefined"));
        }
        let keys_only = matches!(mode, Enumeration::Keys | Enumeration::KeysAndSymbols);
        let exclude = match mode {
            Enumeration::CopyExcept(keys) => keys,
            _ => &[],
        };
        if o.is_str() {
            return Ok(self
                .text(o)
                .encode_utf16()
                .enumerate()
                .filter_map(|(i, c)| {
                    let key = self.str(&i.to_string());
                    if exclude.contains(&key) {
                        return None;
                    }
                    Some((
                        key,
                        if keys_only {
                            V::U
                        } else {
                            self.str(&String::from_utf16_lossy(&[c]))
                        },
                    ))
                })
                .collect());
        }
        if !o.is_ref() {
            return Ok(Vec::new());
        }
        if let Some(fields) = self.inspect(o, |x| match x.direct_fields(self)? {
            DirectFields::Fixed(id, values) => Some(
                generated::LAYOUTS[id as usize]
                    .iter()
                    .copied()
                    .zip(values.iter().copied())
                    .filter(|(key, v)| *v != V::HOLE && !exclude.contains(key))
                    .collect(),
            ),
            DirectFields::Dynamic(fields) if exclude.is_empty() => Some(fields.to_vec()),
            DirectFields::Dynamic(fields) => Some(
                fields
                    .iter()
                    .copied()
                    .filter(|(k, _)| !exclude.contains(k))
                    .collect(),
            ),
        }) {
            return Ok(fields);
        }
        let (mut fields, descriptors, array) = self.inspect(o, |x| {
            (
                x.properties(),
                x.descriptors,
                matches!(x.data, Data::Collection(Collection::Array(_))),
            )
        });
        let mut sort = false;
        fields.retain(|&(k, _)| {
            if exclude.contains(&k) {
                return false;
            }
            if !k.is_str() {
                if !matches!(
                    mode,
                    Enumeration::CopyExcept(_) | Enumeration::KeysAndSymbols
                ) {
                    return false;
                }
                sort = true;
                return true;
            }
            self.key_text(k, |name| {
                sort = sort || Self::index_name(name).is_some();
                !name.starts_with('\0')
            })
        });
        if sort {
            // 数字下标按值排列，字符串和 Symbol 各自保持插入顺序。
            fields.sort_by_key(|&(k, _)| (!k.is_str(), self.index_key(k).unwrap_or(usize::MAX)));
        }
        let mut indices = if array {
            self.array_values(o)
                .into_iter()
                .enumerate()
                .filter_map(|(i, v)| {
                    if v == V::HOLE {
                        return None;
                    }
                    let key = self.str(&i.to_string());
                    (!exclude.contains(&key)).then_some((key, v))
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        // 只固定键的顺序。前一个 getter 可能删除或改写后面的字段。
        if descriptors && !keys_only {
            let mut count = 0;
            for i in 0..fields.len() {
                let key = fields[i].0;
                if let Some(value) = self.own(o, key) {
                    fields[count] = (key, self.property_value(o, value)?);
                    count += 1;
                }
            }
            fields.truncate(count);
        }
        if indices.is_empty() {
            return Ok(fields);
        }
        indices.append(&mut fields);
        Ok(indices)
    }
    pub fn entries(&self, o: V) -> Result<Vec<(V, V)>, V> {
        self.enumerable(o, Enumeration::Entries)
    }
    pub fn keys(&self, o: V) -> R {
        Ok(self.array(
            self.enumerable(o, Enumeration::Keys)?
                .into_iter()
                .map(|(k, _)| k)
                .collect(),
        ))
    }
    // 字面量展开一次性创建数据属性，已有的 setter 不参与。
    pub fn extend_fields(&self, fields: &mut Fields, from: V) -> Result<(), V> {
        if from.is_nullish() {
            return Ok(());
        }
        if from.is_ref()
            && self.inspect(from, |o| match o.direct_fields(self) {
                Some(DirectFields::Dynamic(entries)) => {
                    for &(k, v) in entries {
                        fields.insert(k, v)
                    }
                    true
                }
                Some(DirectFields::Fixed(id, values)) => {
                    for (&key, &value) in generated::LAYOUTS[id as usize].iter().zip(values) {
                        if value != V::HOLE {
                            fields.insert(key, value)
                        }
                    }
                    true
                }
                None => false,
            })
        {
            return Ok(());
        }
        for (k, v) in self.enumerable(from, Enumeration::CopyExcept(&[]))? {
            fields.insert(k, v)
        }
        Ok(())
    }

    pub fn spread(&self, to: V, from: V) -> R {
        if from.is_nullish() {
            return Ok(to);
        }
        let fields = self.enumerable(from, Enumeration::CopyExcept(&[]))?;
        self.put_fields(to, &fields);
        Ok(to)
    }
    // Object.assign 的每一次写入都可能通过 setter 改变下一个源字段。
    pub fn assign(&self, to: V, from: V) -> R {
        if from.is_nullish() {
            return Ok(to);
        }
        for (key, _) in self.enumerable(from, Enumeration::KeysAndSymbols)? {
            if self.has_own(from, key) {
                self.set(to, key, self.get(from, key)?)?;
            }
        }
        Ok(to)
    }
    pub fn rest(&self, o: V, exclude: &[V]) -> R {
        Ok(self.from_fields(self.enumerable(o, Enumeration::CopyExcept(exclude))?, false))
    }
}

#[cfg(test)]
mod tests {
    use super::super::generated::keys;
    use super::*;

    #[test]
    fn keys_and_rest_do_not_evaluate_excluded_getters() {
        let h = Heap::new();
        let source = h.object(&[]);
        let first = h.str("first");
        let later = h.str("later");
        let removed = h.str("removed");
        let getter = h.function(
            |h, _, this, _| {
                h.set(this, h.str("later"), V::T)?;
                h.delete(this, h.str("removed"));
                Ok(V::num(1.))
            },
            &[],
            V::HOLE,
        );
        h.method(source, first, getter, "get");
        h.define(source, later, V::F);
        h.define(source, removed, V::NULL);
        assert_eq!(
            h.array_values(h.keys(source).unwrap()),
            vec![first, later, removed]
        );
        let rest = h.rest(source, &[first]).unwrap();
        assert_eq!(
            h.entries(rest).unwrap(),
            vec![(later, V::F), (removed, V::NULL)]
        );
        assert_eq!(
            h.entries(source).unwrap(),
            vec![(first, V::num(1.)), (later, V::T)]
        );
    }

    #[test]
    fn spread_preserves_symbols_and_overwrites_accessors() {
        let h = Heap::new();
        let target = h.object(&[]);
        let key = h.str("skillCastInfo");
        h.method(
            target,
            key,
            h.function(|_, _, _, _| Err(V::F), &[], V::HOLE),
            "get",
        );
        let symbol = h.alloc(Data::Symbol);
        let source = h.object(&[
            (symbol, V::T),
            (key, V::NULL),
            (h.str("02"), V::F),
            (h.str("2"), V::T),
        ]);
        h.spread(target, source).unwrap();
        assert_eq!(h.get(target, symbol), Ok(V::T));
        assert_eq!(
            h.entries(target).unwrap(),
            vec![(h.str("2"), V::T), (key, V::NULL), (h.str("02"), V::F)]
        );
    }

    #[test]
    fn invalid_buff_writes_cannot_shadow_typed_fields() {
        let h = Heap::new();
        for (data, key, value) in [
            (Data::Lifecycle(Box::default()), keys::ENABLED, V::T),
            (
                Data::Trigger(Box::default()),
                keys::REMAINING_COUNT,
                V::num(3.),
            ),
        ] {
            let state = h.alloc(data);
            h.set(state, key, value).unwrap();
            assert!(h.set(state, key, h.str("invalid")).is_err());
            assert_eq!(h.get(state, key), Ok(value));
            assert!(h.inspect(state, |x| x.fields().is_empty()));
        }
    }

    #[test]
    fn checkpoint_preserves_repeated_references_cycles_and_holes() {
        let h = Heap::new();
        let state = h.alloc(Data::Trigger(Box::default()));
        let root = h.array(vec![state, V::HOLE, state]);
        let parent = h.str("parent");
        h.set(state, parent, root).unwrap();
        let copy = h.clone_graph(root).unwrap();
        let child = h.array_get(copy, 0);
        assert_ne!(child, state);
        assert_eq!(h.array_values(copy), vec![child, V::HOLE, child]);
        assert_eq!(h.get(child, parent), Ok(copy));
    }
}
