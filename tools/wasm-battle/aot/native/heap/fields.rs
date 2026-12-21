//! 普通对象直接持有可枚举字段。有固定布局的对象仅在确实增加额外属性时分配扩展字段。
use super::*;

const INDEX_AFTER: usize = 24;

#[derive(Default)]
pub(crate) struct Fields {
    items: Vec<(V, V)>,
    presence: u64,
    index: Option<Box<ValueMap<usize>>>,
}

impl Fields {
    pub(crate) fn with_capacity(n: usize) -> Self {
        Self {
            items: Vec::with_capacity(n),
            ..Self::default()
        }
    }

    /// 用于已去重且有序的回执或展开结果。
    pub(crate) fn unique(items: Vec<(V, V)>) -> Self {
        let presence = items.iter().fold(0, |bits, (k, _)| bits | Self::bit(*k));
        let mut fields = Self {
            items,
            presence,
            index: None,
        };
        if fields.items.len() >= INDEX_AFTER {
            fields.reindex();
        }
        fields
    }

    fn bit(key: V) -> u64 {
        1u64.rotate_left(key.index() as u32)
    }

    #[inline]
    pub(crate) fn slot(&self, key: V) -> Option<usize> {
        if self.presence & Self::bit(key) == 0 {
            return None;
        }
        if let Some(index) = &self.index {
            return index.get(&key).copied();
        }
        self.items.iter().position(|(k, _)| *k == key)
    }

    pub(crate) fn insert(&mut self, key: V, value: V) {
        if let Some(i) = self.slot(key) {
            self.items[i].1 = value;
        } else {
            if let Some(index) = &mut self.index {
                index.insert(key, self.items.len());
            }
            self.presence |= Self::bit(key);
            self.items.push((key, value));
            if self.items.len() == INDEX_AFTER {
                self.reindex();
            }
        }
    }

    fn reindex(&mut self) {
        let map = self.index.get_or_insert_with(Default::default);
        map.clear();
        map.extend(self.items.iter().enumerate().map(|(i, (key, _))| (*key, i)));
    }

    pub(crate) fn entries(&self) -> &[(V, V)] {
        &self.items
    }
}

impl Object {
    #[inline]
    fn additional(&self) -> Option<&Fields> {
        match &self.data {
            Data::Plain(fields) => Some(fields),
            _ => self.extra.as_deref(),
        }
    }

    fn additional_mut(&mut self) -> &mut Fields {
        match &mut self.data {
            Data::Plain(fields) => fields,
            _ => self.extra.get_or_insert_with(Default::default),
        }
    }

    #[inline]
    pub(crate) fn fields(&self) -> &[(V, V)] {
        self.additional().map_or(&[], Fields::entries)
    }

    #[inline]
    pub(crate) fn field(&self, name: V) -> Option<V> {
        let fields = self.additional()?;
        fields.slot(name).map(|i| fields.items[i].1)
    }

    #[inline]
    pub(crate) fn replace_field(&mut self, name: V, value: V) -> bool {
        if let Some(i) = self.additional().and_then(|f| f.slot(name)) {
            self.additional_mut().items[i].1 = value;
            true
        } else {
            false
        }
    }

    pub(crate) fn delete_field(&mut self, key: V) -> bool {
        if let Some(i) = self.additional().and_then(|f| f.slot(key)) {
            if self.frozen {
                return false;
            }
            let f = self.additional_mut();
            f.items.remove(i);
            if f.index.is_some() {
                f.reindex();
            }
        }
        true
    }

    pub(crate) fn put(&mut self, name: V, value: V) {
        if !self.update_record(name, value) {
            self.additional_mut().insert(name, value);
        }
    }
}
