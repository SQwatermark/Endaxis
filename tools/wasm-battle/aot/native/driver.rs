//! 保留按源代码生成的入口供独立模块和对照构建使用。
use super::{Heap, R, V};

#[allow(dead_code)]
pub(crate) struct Translated(pub V);

#[allow(dead_code)]
impl Translated {
    pub fn dispatch(&mut self, h: &Heap, payload: V) -> R {
        h.call(self.0, V::U, &[payload])
    }

    pub fn roots(&self, roots: &mut Vec<V>) {
        roots.push(self.0);
    }
    pub fn retain(&mut self, _marked: &[bool]) {}
}
