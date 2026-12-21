//! 固定布局实例在构造时分配一段连续的槽。通过类型确定的字段直接读写常量下标。
//! 动态键、展开和删除仍保留对象原来的可枚举属性顺序。
use super::{
    generated::{candidate_layouts, LAYOUTS},
    heap::{Fields, Object},
    *,
};

pub(crate) fn layout_of(keys: impl Iterator<Item = V> + Clone) -> Option<u16> {
    let signature = keys.clone().fold(0u32, |hash, key| {
        hash.wrapping_mul(31).wrapping_add(key.index() as u32)
    });
    candidate_layouts(signature)
        .iter()
        .copied()
        .find(|&id| LAYOUTS[id as usize].iter().copied().eq(keys.clone()))
}

impl Data {
    fn match_record(entries: &[(V, V)]) -> Option<Self> {
        let id = layout_of(entries.iter().map(|&(key, _)| key))?;
        let mut slots = heap::Slots::filled(V::U, entries.len());
        for (slot, &(_, value)) in slots.iter_mut().zip(entries) {
            *slot = value;
        }
        Some(Data::Record(id, slots))
    }
    pub fn from_unique(fields: Vec<(V, V)>) -> Self {
        Self::match_record(&fields).unwrap_or_else(|| Data::Plain(Fields::unique(fields)))
    }
    // 输入和切面复制只在装配时识别一次布局。字段数量、顺序和名称均相同才共用布局。
    pub fn from_fields(fields: Fields) -> Self {
        Self::match_record(fields.entries()).unwrap_or(Data::Plain(fields))
    }
}

impl Object {
    pub fn lookup(&self, key: V) -> Option<V> {
        let v = match &self.data {
            Data::Record(id, values) => LAYOUTS[*id as usize]
                .iter()
                .position(|k| *k == key)
                .map(|i| values[i])
                .filter(|v| *v != V::HOLE),
            data if state_fields::is_state(data) => state_fields::read(&self.data, key),
            _ => None,
        };
        v.or_else(|| self.field(key))
    }
    pub fn update_record(&mut self, key: V, value: V) -> bool {
        match &mut self.data {
            Data::Record(id, values) => {
                if let Some(i) = LAYOUTS[*id as usize].iter().position(|k| *k == key) {
                    if values[i] != V::HOLE || self.prototype.is_ref() {
                        values[i] = value;
                        return true;
                    }
                }
                false
            }
            data if state_fields::is_state(data) => state_fields::write(&mut self.data, key, value),
            _ => false,
        }
    }
    pub fn properties(&self) -> Vec<(V, V)> {
        let mut fields = match &self.data {
            Data::Record(id, values) => LAYOUTS[*id as usize]
                .iter()
                .copied()
                .zip(values.iter().copied())
                .filter(|&(_, v)| v != V::HOLE)
                .collect::<Vec<_>>(),
            data if state_fields::is_state(data) => state_fields::keys(&self.data)
                .iter()
                .map(|&k| (k, state_fields::read(&self.data, k).unwrap()))
                .collect(),
            _ => return self.fields().to_vec(),
        };
        fields.extend_from_slice(self.fields());
        fields
    }
    pub fn delete_record_key(&mut self, key: V) -> Option<bool> {
        if let Data::Record(id, values) = &mut self.data {
            if let Some(i) = LAYOUTS[*id as usize].iter().position(|k| *k == key) {
                if values[i] != V::HOLE {
                    if self.frozen {
                        return Some(false);
                    }
                    // 同名键下次写回时应当排到末尾。
                    values[i] = V::HOLE;
                    return Some(true);
                }
            }
        }
        None
    }
}

impl Heap {
    #[inline]
    pub fn known_instance(&self, o: V, layout: u16) -> bool {
        o.is_ref()
            && self.inspect(o, |x| {
                x.fields().is_empty() && matches!(x.data,Data::Record(id,_) if id==layout)
            })
    }
    #[inline]
    pub fn checked_field(&self, o: V, layout: u16, index: usize) -> Option<V> {
        if !o.is_ref() {
            return None;
        }
        self.read(o, |d| match d {
            Data::Record(id, slots) if *id == layout && slots[index] != V::HOLE => {
                Some(slots[index])
            }
            _ => None,
        })
    }
    pub fn record(&self, layout: u16, slots: &[V]) -> V {
        debug_assert_eq!(slots.len(), LAYOUTS[layout as usize].len());
        self.alloc(Data::Record(layout, self.slots(slots)))
    }
    #[inline]
    pub fn fixed(&self, o: V, i: usize) -> V {
        self.read(o, |d| match d {
            Data::Record(_, v) => {
                if v[i] == V::HOLE {
                    V::U
                } else {
                    v[i]
                }
            }
            _ => unreachable!("invalid class receiver"),
        })
    }
    #[inline]
    pub fn write_fixed(&self, o: V, i: usize, v: V) {
        self.write(o, |d| match d {
            Data::Record(_, items) => items[i] = v,
            _ => unreachable!("invalid class receiver"),
        })
    }
    // 已存在的普通数据字段可以直接改写。冻结对象、访问器和删除后重新添加的键
    // 仍交给通用赋值逻辑处理，保持 setter 顺序及可枚举属性顺序。
    #[track_caller]
    #[inline]
    pub fn store_column(&self, o: V, k: V, v: V, offset: impl FnOnce(u16) -> Option<usize>) -> R {
        if o.is_ref()
            && self.change(o, |x| {
                if x.descriptors || x.frozen {
                    return false;
                }
                match &mut x.data {
                    Data::Record(id, values) => {
                        if let Some(i) = offset(*id) {
                            if values[i] != V::HOLE {
                                values[i] = v;
                                return true;
                            }
                        }
                    }
                    data if state_fields::is_state(data) => {
                        return state_fields::write(&mut x.data, k, v)
                    }
                    Data::Plain(_) => {}
                    _ => return false,
                }
                x.replace_field(k, v)
            })
        {
            return Ok(v);
        }
        self.set(o, k, v)
    }
    #[track_caller]
    #[inline]
    pub fn column(&self, o: V, k: V, offset: impl FnOnce(u16) -> Option<usize>) -> R {
        if !o.is_ref() {
            return self.get(o, k);
        }
        let direct = self.inspect(o, |x| {
            match &x.data {
                Data::Record(id, values) => {
                    if let Some(i) = offset(*id) {
                        if values[i] != V::HOLE {
                            return Some(values[i]);
                        }
                    }
                }
                data if state_fields::is_state(data) => {
                    if let Some(v) = state_fields::read(data, k) {
                        return Some(v);
                    }
                }
                Data::Collection(Collection::Array(a)) if k == generated::keys::LENGTH => {
                    return Some(V::num(a.len() as f64))
                }
                Data::Collection(Collection::Table(_)) if k == generated::keys::SIZE => {
                    return Some(V::num(self.collection_len(o) as f64))
                }
                Data::Plain(_) => {}
                _ => return None,
            }
            if x.descriptors {
                return None;
            }
            if let Some(v) = x.field(k) {
                return Some(v);
            }
            if x.prototype.is_ref() {
                None
            } else {
                Some(V::U)
            }
        });
        match direct {
            Some(v) => Ok(v),
            None => self.get(o, k),
        }
    }
}
