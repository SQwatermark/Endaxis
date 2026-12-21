//! 切面按对象身份复制。先为每个可达对象登记新句柄，再重连子对象，允许环和共享黑板。
//! 领域状态按自身类型复制，不必展开字段后再通过名字构建一遍。
use super::{heap::ValueMap, *};
use std::collections::hash_map::Entry;

#[derive(Default)]
struct Copies {
    seen: ValueMap<V>,
    pending: Vec<(V, V)>,
}

impl Copies {
    fn reserve(&mut self, h: &Heap, original: V) -> V {
        if !original.is_ref() {
            return original;
        }
        match self.seen.entry(original) {
            Entry::Occupied(old) => *old.get(),
            Entry::Vacant(slot) => {
                let target = h.object(&[]);
                slot.insert(target);
                self.pending.push((original, target));
                target
            }
        }
    }

    fn content(&mut self, h: &Heap, source: V) -> Result<Data, V> {
        let direct = h.inspect(source, |obj| {
            match &obj.data {
                Data::Collection(c) if c.cloneable() => Some(Data::Collection(c.clone())),
                // 类实例、访问器、额外的动态字段和已删除字段需要按可枚举属性复制。
                Data::Record(layout, values)
                    if !obj.prototype.is_ref()
                        && obj.fields().is_empty()
                        && !obj.descriptors
                        && !values.contains(&V::HOLE) =>
                {
                    Some(Data::Record(*layout, values.clone()))
                }
                Data::Timeline(progress) => Some(Data::Timeline(progress.clone())),
                data => state_fields::copied(data),
            }
        });
        if let Some(mut data) = direct {
            let child = |v| Ok(self.reserve(h, v));
            match &mut data {
                Data::Collection(c) => c.remap(child)?,
                Data::Record(_, values) => {
                    for v in values.iter_mut() {
                        *v = self.reserve(h, *v);
                    }
                }
                Data::Timeline(_) => {}
                state => state_fields::remap(state, child)?,
            }
            return Ok(data);
        }
        if h.is_function(source) || !h.collection_name(source).is_empty() {
            return Err(h.error("Non-cloneable value in checkpoint"));
        }
        let mut fields = h.entries(source)?;
        for (_, v) in &mut fields {
            *v = self.reserve(h, *v);
        }
        Ok(Data::from_unique(fields))
    }
}

impl Heap {
    pub fn clone_graph(&self, root: V) -> R {
        if !root.is_ref() {
            return Ok(root);
        }
        let mut copies = Copies::default();
        let result = copies.reserve(self, root);
        while let Some((source, target)) = copies.pending.pop() {
            let data = copies.content(self, source)?;
            let extra = if state_fields::is_state(&data) {
                self.inspect(source, |o| o.fields().to_vec())
            } else {
                Vec::new()
            };
            self.write(target, |d| *d = data);
            for (key, v) in extra {
                let child = copies.reserve(self, v);
                self.define(target, key, child);
            }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ability_checkpoint_preserves_optional_strings_and_forks_referenced_state() {
        let h = Heap::new();
        let key = h.str("active cast unique to this checkpoint");
        let request = h.object(&[]);
        let ability = h.alloc(Data::Ability(Box::new(battle::abilities::State {
            current_skill_key: Some(key),
            post_skill_cast_request: Some(request),
            ..Default::default()
        })));
        h.define(request, h.str("owner"), ability);
        let copy = h.clone_graph(ability).unwrap();
        h.collect(&[copy]);
        let (saved, child) = h.read(copy, |data| {
            let Data::Ability(state) = data else {
                unreachable!()
            };
            assert!(state.combo_offset_target_skill_key.is_none());
            (
                state.current_skill_key.unwrap(),
                state.post_skill_cast_request.unwrap(),
            )
        });
        assert_eq!(
            h.text(saved).as_ref(),
            "active cast unique to this checkpoint"
        );
        assert_ne!(child, request);
        assert_eq!(h.get(child, h.str("owner")), Ok(copy));
    }

    #[test]
    fn state_shares_copied_children_even_when_they_are_map_keys() {
        let h = Heap::new();
        let state = h.alloc(Data::Skill(Box::default()));
        let object = h.object(&[(h.str("self"), state)]);
        let index = h.collection_new("Map", &[]).unwrap();
        h.collection_call(index, "set", &[object, state]).unwrap();
        for i in 1..11 {
            h.collection_call(index, "set", &[V::num(i as f64), object])
                .unwrap();
        }
        h.write(state, |d| {
            let Data::Skill(s) = d else { unreachable!() };
            s.target_context = object;
            s.input_targets = index;
            s.passed_frames = 6.5;
        });
        let extras = h.str("extra references");
        h.define(state, extras, object);
        let copy = h.clone_graph(state).unwrap();
        let (target, map) = h.read(copy, |d| {
            let Data::Skill(s) = d else { unreachable!() };
            assert_eq!(s.passed_frames, 6.5);
            (s.target_context, s.input_targets)
        });
        assert_ne!(target, object);
        assert_ne!(map, index);
        assert_eq!(h.get(copy, extras), Ok(target));
        assert_eq!(h.get(target, h.str("self")), Ok(copy));
        assert_eq!(h.map_value(map, target), copy);
        assert_eq!(h.map_value(map, object), V::U);
        assert_eq!(h.map_value(map, V::num(1.)), target);
    }
}
