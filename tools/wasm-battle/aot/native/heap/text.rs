//! 字面量和字段名在构建时已经编号。会话只为输入数据和运行中产生的新字符串分配内存。
use super::*;
use generated::STRINGS;
use std::ops::Deref;

const NAMES: usize = (STRINGS.len() * 2 + 1).next_power_of_two();

const fn home(bytes: &[u8]) -> usize {
    let mut hash = 2166136261u32;
    let mut i = 0;
    while i < bytes.len() {
        hash = (hash ^ bytes[i] as u32).wrapping_mul(16777619);
        i += 1;
    }
    hash as usize & (NAMES - 1)
}

// 只在运行中由文本寻找已有编号时使用。编译生成的字段访问直接引用编号或字段偏移。
static LITERALS: [u16; NAMES] = {
    assert!(STRINGS.len() < u16::MAX as usize);
    let mut keys = [0; NAMES];
    let mut i = 0;
    while i < STRINGS.len() {
        let mut pos = home(STRINGS[i].as_bytes());
        while keys[pos] != 0 {
            pos = (pos + 1) & (NAMES - 1);
        }
        keys[pos] = (i + 1) as u16;
        i += 1;
    }
    keys
};

fn literal(text: &str) -> Option<V> {
    let mut pos = home(text.as_bytes());
    loop {
        let id = LITERALS[pos].checked_sub(1)? as usize;
        if STRINGS[id] == text {
            return Some(V::text(id));
        }
        pos = (pos + 1) & (NAMES - 1);
    }
}

pub(crate) enum Text {
    Static(&'static str),
    Dynamic(Rc<str>),
}

impl AsRef<str> for Text {
    fn as_ref(&self) -> &str {
        match self {
            Self::Static(s) => s,
            Self::Dynamic(s) => s,
        }
    }
}
impl Deref for Text {
    type Target = str;
    fn deref(&self) -> &str {
        self.as_ref()
    }
}
impl std::fmt::Display for Text {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_ref())
    }
}

#[derive(Default)]
pub(super) struct Strings {
    index: HashMap<Rc<str>, V>,
    values: Vec<Option<Rc<str>>>,
    free: Vec<usize>,
}
impl Strings {
    #[cfg(test)]
    pub(super) fn contains(&self, key: &str) -> bool {
        self.index.contains_key(key)
    }

    pub(super) fn marks(&self) -> Vec<bool> {
        vec![false; self.values.len()]
    }
    pub(super) fn mark(live: &mut [bool], v: V) {
        if v.index() >= STRINGS.len() {
            live[v.index() - STRINGS.len()] = true;
        }
    }
    pub(super) fn retain_live(&mut self, live: &[bool]) {
        for (i, value) in self.values.iter_mut().enumerate() {
            if !live[i] {
                if let Some(text) = value.take() {
                    self.index.remove(text.as_ref());
                    self.free.push(i);
                }
            }
        }
    }
}
impl Heap {
    pub fn str(&self, text: &str) -> V {
        if let Some(id) = literal(text) {
            return id;
        }
        let mut strings = self.strings.borrow_mut();
        if let Some(v) = strings.index.get(text) {
            return *v;
        }
        let i = strings.free.pop().unwrap_or(strings.values.len());
        let v = V::text(STRINGS.len() + i);
        let owned: Rc<str> = text.into();
        if i == strings.values.len() {
            strings.values.push(Some(owned.clone()));
        } else {
            strings.values[i] = Some(owned.clone());
        }
        strings.index.insert(owned, v);
        v
    }
    #[inline]
    pub fn text(&self, v: V) -> Text {
        if let Some(s) = STRINGS.get(v.index()) {
            return Text::Static(s);
        }
        Text::Dynamic(
            self.strings.borrow().values[v.index() - STRINGS.len()]
                .as_ref()
                .expect("unreachable string handle")
                .clone(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiled_names_do_not_allocate_per_session() {
        let h = Heap::new();
        for (id, text) in STRINGS.iter().enumerate() {
            assert_eq!(h.str(text), V::text(id));
            assert_eq!(h.text(V::text(id)).as_ref(), *text);
        }
        assert!(h.strings.borrow().values.is_empty());
        let text = "⌚/战斗/自定义名称";
        let tag = h.str(text);
        assert_eq!(h.str(text), tag);
        assert_eq!(h.text(tag).as_ref(), text);
        h.collect(&[tag]);
        assert_eq!(h.text(tag).as_ref(), text);
        h.collect(&[]);
        assert!(!h.strings.borrow().index.contains_key(text));
    }
}
