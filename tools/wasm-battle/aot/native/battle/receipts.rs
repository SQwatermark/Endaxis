//! 封存的回执段只读。不同分支能共享同一前缀，分支末尾尚未封存的记录从不共享。
use std::collections::HashSet;
use std::hash::Hash;

pub const SEGMENT_SIZE: usize = 256;

pub struct Segment<T> {
    pub previous: Option<T>,
    pub start: usize,
    pub entries: Box<[T]>,
}

impl<T> Segment<T> {
    pub fn end(&self) -> usize {
        self.start + self.entries.len()
    }
}

pub trait Store<T: Copy> {
    fn with_segment<R>(&self, id: T, visit: impl FnOnce(&Segment<T>) -> R) -> R;
}

pub fn len<T: Copy>(storage: &impl Store<T>, head: Option<T>) -> usize {
    head.map_or(0, |id| storage.with_segment(id, Segment::end))
}

/// 沿前驱链反向访问，按序号直接填到最终位置，不分配段列表或中间记录数组。
pub fn range<T: Copy + Default>(
    storage: &impl Store<T>,
    mut head: Option<T>,
    from: usize,
    to: usize,
) -> Vec<T> {
    let mut entries = vec![T::default(); to - from];
    if from == to {
        return entries;
    }
    while let Some(id) = head {
        head = storage.with_segment(id, |segment| {
            let start = segment.start.max(from);
            let end = segment.end().min(to);
            if start < end {
                entries[start - from..end - from]
                    .copy_from_slice(&segment.entries[start - segment.start..end - segment.start]);
            }
            if segment.start <= from {
                None
            } else {
                segment.previous
            }
        });
    }
    entries
}

pub struct Publication<T> {
    pub id: u64,
    segments: HashSet<T>,
}

impl<T: Copy + Default + Eq + Hash> Publication<T> {
    pub fn empty() -> Self {
        Self {
            id: 0,
            segments: HashSet::new(),
        }
    }
    pub fn retain(&mut self, alive: impl Fn(&T) -> bool) {
        self.segments.retain(alive);
    }
    pub fn publish(
        &mut self,
        storage: &impl Store<T>,
        head: Option<T>,
        id: u64,
        compatible: bool,
    ) -> (usize, Vec<T>) {
        let mut node = head;
        let mut common = 0;
        let mut segments = HashSet::new();
        while let Some(current) = node {
            segments.insert(current);
            node = storage.with_segment(current, |segment| {
                if common == 0 && compatible && self.segments.contains(&current) {
                    common = segment.end();
                }
                segment.previous
            });
        }
        self.id = id;
        self.segments = segments;
        (common, range(storage, head, common, len(storage, head)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    impl Store<usize> for Vec<Segment<usize>> {
        fn with_segment<R>(&self, id: usize, visit: impl FnOnce(&Segment<usize>) -> R) -> R {
            visit(&self[id])
        }
    }
    #[test]
    fn divergent_branches_only_reuse_their_common_segments() {
        let store = vec![
            Segment {
                previous: None,
                start: 0,
                entries: Box::new([1, 2]),
            },
            Segment {
                previous: Some(0),
                start: 2,
                entries: Box::new([3, 4, 5]),
            },
            Segment {
                previous: Some(0),
                start: 2,
                entries: Box::new([3, 4, 6]),
            },
        ];
        assert_eq!(range(&store, Some(1), 1, 4), [2, 3, 4]);
        let mut publication = Publication::empty();
        assert_eq!(
            publication.publish(&store, Some(1), 1, false),
            (0, vec![1, 2, 3, 4, 5])
        );
        assert_eq!(
            publication.publish(&store, Some(2), 2, true),
            (2, vec![3, 4, 6])
        );
        assert_eq!(publication.publish(&store, Some(2), 3, true), (5, vec![]));
        publication.retain(|id| *id == 0);
        assert_eq!(
            publication.publish(&store, Some(2), 4, true),
            (2, vec![3, 4, 6])
        );
        assert_eq!(publication.publish(&store, None, 5, true), (0, vec![]));
    }
}
