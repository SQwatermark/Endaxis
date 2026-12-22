use super::Buff;

/// 全局顺序决定跨宿主查询的遍历顺序。更新和监听只访问同一宿主，沿用相同顺序。
/// 位置只在容器内部使用，跨回调引用实例必须保留 id。
#[derive(Clone, Default)]
pub struct BuffStore {
    entries: Vec<Buff>,
    owners: std::collections::BTreeMap<usize, Vec<usize>>,
}

impl BuffStore {
    pub fn iter(&self) -> std::slice::Iter<'_, Buff> {
        self.entries.iter()
    }

    pub fn iter_mut(&mut self) -> std::slice::IterMut<'_, Buff> {
        self.entries.iter_mut()
    }

    pub fn positions(&self, owner: usize) -> &[usize] {
        self.owners.get(&owner).map_or(&[], Vec::as_slice)
    }

    pub fn owned_by(&self, owner: usize) -> impl DoubleEndedIterator<Item = &Buff> {
        self.positions(owner).iter().map(|&pos| &self.entries[pos])
    }

    pub fn push(&mut self, buff: Buff) {
        self.owners
            .entry(buff.owner)
            .or_default()
            .push(self.entries.len());
        self.entries.push(buff);
    }

    pub fn register(&mut self, position: usize) {
        self.entries[position].registered = true;
        // Start / Enable 中创建的子实例先于父实例注册。
        if position + 1 != self.entries.len() {
            self.entries[position..].rotate_left(1);
            self.reindex_from(position);
        }
    }

    pub fn remove(&mut self, position: usize) -> Buff {
        let removed = self.entries.remove(position);
        self.reindex_from(position);
        removed
    }

    fn reindex_from(&mut self, start: usize) {
        for positions in self.owners.values_mut() {
            positions.truncate(positions.partition_point(|&p| p < start));
        }
        for pos in start..self.entries.len() {
            self.owners
                .get_mut(&self.entries[pos].owner)
                .unwrap()
                .push(pos);
        }
        self.owners.retain(|_, positions| !positions.is_empty());
    }

    pub fn finished_before(&self, owner: usize, before: usize) -> Option<usize> {
        let positions = self.positions(owner);
        let limit = if before == usize::MAX {
            positions.len()
        } else {
            positions.partition_point(|&pos| pos < before)
        };
        positions[..limit]
            .iter()
            .rev()
            .copied()
            .find(|&pos| self.entries[pos].dead)
    }

    pub fn recycle(&mut self, owner: usize) {
        let Some(first) = self
            .positions(owner)
            .iter()
            .copied()
            .find(|&pos| self.entries[pos].dead)
        else {
            return;
        };
        self.entries.retain(|b| !b.dead || b.owner != owner);
        self.reindex_from(first);
    }
}

impl std::ops::Index<usize> for BuffStore {
    type Output = Buff;
    fn index(&self, index: usize) -> &Buff {
        &self.entries[index]
    }
}

impl std::ops::IndexMut<usize> for BuffStore {
    fn index_mut(&mut self, index: usize) -> &mut Buff {
        &mut self.entries[index]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(buffs: &BuffStore, owner: usize) -> Vec<usize> {
        buffs.owned_by(owner).map(|b| b.id).collect()
    }

    #[test]
    fn registration_recycle_and_restore_preserve_owner_order() {
        let mut buffs = BuffStore::default();
        // 父实例启动时，在两个宿主上创建子实例。
        for (i, owner) in [1, 2, 1, 2, 1].into_iter().enumerate() {
            buffs.push(Buff {
                id: i + 1,
                owner,
                ..Buff::default()
            });
            if i != 0 {
                buffs.register(i);
            }
        }
        buffs.register(0);
        assert_eq!(ids(&buffs, 1), [3, 5, 1]);
        assert_eq!(ids(&buffs, 2), [2, 4]);
        let saved = buffs.clone();
        buffs[0].dead = true;
        buffs[1].dead = true;
        buffs[4].dead = true;
        buffs.recycle(1);
        assert_eq!(ids(&buffs, 1), [5]);
        assert_eq!(ids(&buffs, 2), [2, 4]);
        let other = buffs.positions(2)[1];
        buffs[other].dead = true;
        let last = buffs.finished_before(2, usize::MAX).unwrap();
        assert_eq!(buffs.remove(last).id, 4);
        let first = buffs.finished_before(2, last).unwrap();
        assert_eq!(buffs.remove(first).id, 2);
        assert!(buffs.positions(2).is_empty());
        assert_eq!(ids(&buffs, 1), [5]);
        buffs.clone_from(&saved);
        assert_eq!(ids(&buffs, 1), [3, 5, 1]);
        assert_eq!(ids(&buffs, 2), [2, 4]);
        assert!(buffs.iter().all(|b| b.registered && !b.dead));
    }
}
