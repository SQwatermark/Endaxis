//! 短记录和闭包的捕获项与主体一起存放。较长的定长数据按长度回收，
//! 避免执行和还原每个动作都单独申请小块内存。
use super::{Data, V};
use std::ops::{Deref, DerefMut};

#[derive(Clone)]
pub(crate) enum Slots<const N: usize> {
    Inline { len: u8, items: [V; N] },
    Owned(Box<[V]>),
}

impl<const N: usize> Slots<N> {
    pub(crate) fn filled(value: V, len: usize) -> Self {
        if len <= N {
            Self::Inline {
                len: len as u8,
                items: [value; N],
            }
        } else {
            Self::Owned(vec![value; len].into_boxed_slice())
        }
    }
}

impl<const N: usize> Deref for Slots<N> {
    type Target = [V];
    #[inline]
    fn deref(&self) -> &[V] {
        match self {
            Self::Inline { len, items } => &items[..*len as usize],
            Self::Owned(items) => items,
        }
    }
}

impl<const N: usize> DerefMut for Slots<N> {
    #[inline]
    fn deref_mut(&mut self) -> &mut [V] {
        match self {
            Self::Inline { len, items } => &mut items[..*len as usize],
            Self::Owned(items) => items,
        }
    }
}

#[derive(Default)]
pub(super) struct SlotCache {
    by_length: [Vec<Box<[V]>>; 17],
    words: usize,
}

impl SlotCache {
    pub(super) fn copy<const N: usize>(&mut self, source: &[V]) -> Slots<N> {
        self.copy_to(source, source.len())
    }
    pub(super) fn copy_to<const N: usize>(&mut self, source: &[V], len: usize) -> Slots<N> {
        debug_assert!(len >= source.len());
        if len <= N {
            let mut items = [V::U; N];
            items[..source.len()].copy_from_slice(source);
            return Slots::Inline {
                len: len as u8,
                items,
            };
        }
        let mut items = if let Some(items) = self.by_length.get_mut(len).and_then(Vec::pop) {
            self.words -= len;
            items
        } else if len == source.len() {
            return Slots::Owned(source.into());
        } else {
            vec![V::U; len].into_boxed_slice()
        };
        items[..source.len()].copy_from_slice(source);
        items[source.len()..].fill(V::U);
        Slots::Owned(items)
    }
    pub(super) fn recycle(&mut self, data: Data) {
        let slots = match data {
            Data::Function(_, Slots::Owned(items), _) | Data::Record(_, Slots::Owned(items)) => {
                items
            }
            _ => return,
        };
        let n = slots.len();
        if n < self.by_length.len() && self.words + n <= 262144 {
            self.words += n;
            self.by_length[n].push(slots)
        }
    }
}
