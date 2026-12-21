//! 跨函数的值仅占一个字。浮点数保留位模式，引用指向本次会话的对象槽。
mod collector;
mod fields;
pub(super) use fields::Fields;
mod slots;
use slots::SlotCache;
pub(super) use slots::Slots;
mod text;

use super::*;
use collector::{Age, Collector};
use std::cell::Cell;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::rc::Rc;
use text::Strings;
pub(super) use text::Text;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(super) struct V(u64);

// 这里只索引单个内核值。字符串在装载时已经被替换为会话内的序号。
#[derive(Default)]
pub(super) struct ValueHash(u64);
impl Hasher for ValueHash {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write_u64(&mut self, v: u64) {
        let n = (v ^ (v >> 32)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        self.0 = n ^ (n >> 32);
    }
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_u64(self.0 ^ byte as u64);
        }
    }
}
pub(super) type ValueMap<T> = HashMap<V, T, BuildHasherDefault<ValueHash>>;

const REF: u64 = 0x7ffa_0000_0000_0000;
const TEXT: u64 = 0x7ffb_0000_0000_0000;
const SPECIAL: u64 = 0x7ffc_0000_0000_0000;
const MASK: u64 = 0xffff_0000_0000_0000;
impl V {
    pub const U: Self = Self(SPECIAL);
    pub const NULL: Self = Self(SPECIAL + 1);
    pub const T: Self = Self(SPECIAL + 2);
    pub const F: Self = Self(SPECIAL + 3);
    pub const HOLE: Self = Self(SPECIAL + 4);
    pub fn num(n: f64) -> Self {
        if n.is_nan() {
            Self(f64::NAN.to_bits())
        } else {
            Self(n.to_bits())
        }
    }
    pub const fn text(i: usize) -> Self {
        Self(TEXT | i as u64)
    }
    pub const fn bool(b: bool) -> Self {
        if b {
            Self::T
        } else {
            Self::F
        }
    }
    pub fn is_ref(self) -> bool {
        self.0 & MASK == REF
    }
    pub fn is_str(self) -> bool {
        self.0 & MASK == TEXT
    }
    pub fn is_num(self) -> bool {
        (self.0 & 0x7fff_0000_0000_0000) < REF
    }
    pub fn is_nullish(self) -> bool {
        matches!(self, Self::NULL | Self::U)
    }
    pub fn number(self) -> f64 {
        f64::from_bits(self.0)
    }
    pub fn index(self) -> usize {
        self.0 as u32 as usize
    }
}

impl Default for V {
    fn default() -> Self {
        Self::U
    }
}

pub(super) type Code = fn(&Heap, V, V, &[V]) -> R;

pub(super) enum Data {
    Plain(Fields),
    Record(u16, Slots<3>),
    ActionNode(battle::action_step::ActionNode<V>),
    ActionBindings(Box<step_bridge::Bindings>),
    ActionHandlers(Box<step_bridge::Handlers>),
    BuffOperations(Box<buff_tick::Operations>),
    BuffPlan(Rc<buff_tick::Plan>),
    BuffTarget(Rc<buff_tick::Target>),
    Timeline(Box<battle::timeline::Progress>),
    Ability(Box<battle::abilities::State<V>>),
    Clock(battle::frame::Clock),
    Resources(Box<battle::resources::Resources<V>>),
    Vitals(Box<battle::resources::Vitals<V>>),
    ScaleCurve(Box<battle::dilation::Curve>),
    GlobalDilation(Box<battle::dilation::Global<V>>),
    EntityDilation(Box<battle::dilation::Entity<V>>),
    ScaleInheritance(Box<battle::dilation::Inheritance<V>>),
    Skill(Box<battle::skills::Execution<V>>),
    Clocks(Box<battle::dilation::Clocks<V>>),
    Timer(battle::timers::Timer),
    ReceiptSegment(battle::receipts::Segment<V>),
    AbilityPlan(Rc<bindings::AbilityPlan>),
    TimelinePlan(Rc<bindings::TimelinePlan>),
    FramePlan(Rc<bindings::FramePlan>),
    EntityPlan(Rc<battle::entities::Plan<V, Callback>>),
    ProjectileBinding(Rc<battle::projectiles::Binding<V, Callback>>),
    TickBinding(buff_tick::Binding),
    Lifecycle(Box<battle::lifecycle::BuffLifecycle>),
    Trigger(Box<battle::lifecycle::BuffTrigger>),
    Cell(V),
    Collection(Collection),
    Function(Code, Slots<2>, V),
    Native(&'static str),
    Bound(V, V),
    Accessor(V, V),
    Regex(strings::Pattern),
    Generator(V),
    Symbol,
    Error,
    Free,
}

pub(super) struct Object {
    pub data: Data,
    pub prototype: V,
    extra: Option<Box<Fields>>,
    pub frozen: bool,
    pub descriptors: bool,
    pub instance_layout: u16,
    age: Age,
}
impl Object {
    fn new(data: Data) -> Self {
        Self {
            data,
            prototype: V::U,
            extra: None,
            frozen: false,
            descriptors: false,
            instance_layout: 0,
            age: Age::New,
        }
    }
    fn trace(&self, mut visit: impl FnMut(V)) {
        visit(self.prototype);
        for &(k, v) in self.fields() {
            visit(k);
            visit(v);
        }
        match &self.data {
            Data::Record(_, slots) => {
                for &v in slots.iter() {
                    visit(v);
                }
            }
            data if state_fields::is_state(data) => state_fields::visit(data, visit),
            Data::ActionBindings(items) => items.trace(visit),
            Data::ActionHandlers(items) => items.trace(visit),
            Data::BuffOperations(operations) => operations.trace(visit),
            Data::BuffPlan(plan) => plan.trace(visit),
            Data::BuffTarget(target) => target.trace(visit),
            Data::AbilityPlan(plan) => plan.trace(visit),
            Data::ReceiptSegment(segment) => {
                if let Some(previous) = segment.previous {
                    visit(previous);
                }
                for &entry in &segment.entries {
                    visit(entry);
                }
            }
            Data::TimelinePlan(plan) => plan.trace(visit),
            Data::FramePlan(plan) => plan.trace(visit),
            Data::EntityPlan(plan) => plan.trace(visit, |cb, walk| cb.trace(walk)),
            Data::ProjectileBinding(binding) => binding.trace(visit, |cb, walk| cb.trace(walk)),
            Data::TickBinding(binding) => binding.trace(visit),
            Data::Function(_, captures, bound) => {
                visit(*bound);
                for &v in captures.iter() {
                    visit(v);
                }
            }
            Data::Bound(a, b) | Data::Accessor(a, b) => {
                visit(*a);
                visit(*b);
            }
            Data::Collection(items) => items.trace(visit),
            Data::Cell(v) | Data::Generator(v) => visit(*v),
            _ => {}
        }
    }
}

#[derive(Default)]
struct Pool {
    objects: Vec<Object>,
    free: Vec<usize>,
    slots: SlotCache,
    gc: Collector,
}

pub(super) struct Heap {
    pub(crate) action_programs: step_bridge::Programs,
    pool: RefCell<Pool>,
    strings: RefCell<Strings>,
    natives: RefCell<HashMap<&'static str, V>>,
    globals: Box<[Cell<V>]>,
}

impl Heap {
    pub fn new() -> Self {
        Self {
            action_programs: step_bridge::Programs::default(),
            pool: RefCell::new(Pool::default()),
            strings: RefCell::new(Strings::default()),
            natives: RefCell::new(HashMap::new()),
            globals: vec![Cell::new(V::U); generated::GLOBAL_COUNT].into_boxed_slice(),
        }
    }
    pub fn global(&self, i: usize) -> V {
        self.globals[i].get()
    }
    pub fn set_global(&self, i: usize, v: V) {
        self.globals[i].set(v)
    }
    pub fn alloc(&self, data: Data) -> V {
        self.alloc_object(Object::new(data))
    }
    /// 枚举已去重并保留了键顺序，可以将数组的所有权直接交给新记录。
    pub fn from_fields(&self, fields: Vec<(V, V)>, frozen: bool) -> V {
        self.alloc_data(Data::from_unique(fields), frozen)
    }
    pub fn alloc_data(&self, data: Data, frozen: bool) -> V {
        let mut object = Object::new(data);
        object.frozen = frozen;
        self.alloc_object(object)
    }
    /// 复制普通记录时沿用固定字段顺序。布局可以在尾部追加字段，拷贝完成后再递归处理引用。
    pub fn copy_record(
        &self,
        source: V,
        layout: impl FnOnce(u16) -> Option<u16>,
    ) -> Option<(u16, Slots<3>)> {
        if !source.is_ref() {
            return None;
        }
        let mut pool = self.pool.borrow_mut();
        let Pool { objects, slots, .. } = &mut *pool;
        let object = &objects[source.index()];
        let Data::Record(id, fields) = &object.data else {
            return None;
        };
        if !generated::DIRECT_FIELDS[*id as usize]
            || object.prototype.is_ref()
            || !object.fields().is_empty()
            || object.descriptors
            || fields.contains(&V::HOLE)
        {
            return None;
        }
        let target = layout(*id)?;
        let keys = generated::LAYOUTS[target as usize];
        debug_assert!(keys.starts_with(generated::LAYOUTS[*id as usize]));
        Some((target, slots.copy_to(fields, keys.len())))
    }
    fn alloc_object(&self, object: Object) -> V {
        let mut pool = self.pool.borrow_mut();
        let i = if let Some(i) = pool.free.pop() {
            pool.objects[i] = object;
            i
        } else {
            let i = pool.objects.len();
            pool.objects.push(object);
            i
        };
        pool.gc.fresh.push(i);
        V(REF | i as u64)
    }
    #[inline(always)]
    pub fn inspect<T>(&self, o: V, read: impl FnOnce(&Object) -> T) -> T {
        debug_assert!(o.is_ref());
        read(&self.pool.borrow().objects[o.index()])
    }
    #[inline(always)]
    pub fn change<T>(&self, o: V, write: impl FnOnce(&mut Object) -> T) -> T {
        debug_assert!(o.is_ref());
        write(self.pool.borrow_mut().changing(o.index()))
    }
    #[inline(always)]
    pub fn read<T>(&self, o: V, read: impl FnOnce(&Data) -> T) -> T {
        self.inspect(o, |x| read(&x.data))
    }
    #[inline(always)]
    pub fn write<T>(&self, o: V, write: impl FnOnce(&mut Data) -> T) -> T {
        self.change(o, |x| write(&mut x.data))
    }
    /// 只推进生命周期和触发计时。会修改其他引用的回调在释放批量借用后执行。
    pub fn buff_states<T>(&self, run: impl FnOnce(&mut buff_tick::States<'_>) -> T) -> T {
        run(&mut buff_tick::States::new(
            &mut self.pool.borrow_mut().objects,
        ))
    }
    /// 时间线的进度只含区间下标，没有指向新对象的引用。
    #[inline]
    pub fn timeline<T>(
        &self,
        slot: V,
        run: impl FnOnce(&mut battle::timeline::Progress) -> T,
    ) -> T {
        let mut pool = self.pool.borrow_mut();
        let Data::Timeline(progress) = &mut pool.objects[slot.index()].data else {
            unreachable!("timeline state")
        };
        run(progress)
    }
    /// 同时借用两个不同的对象。原地复制集合时只标记写入端，不暂存中间条目。
    pub(super) fn copy_from<T>(
        &self,
        to: V,
        from: V,
        write: impl FnOnce(&mut Data, &Data) -> T,
    ) -> T {
        debug_assert!(to.is_ref() && from.is_ref() && to != from);
        let mut pool = self.pool.borrow_mut();
        pool.changing(to.index());
        let [target, source] = pool
            .objects
            .get_disjoint_mut([to.index(), from.index()])
            .unwrap();
        write(&mut target.data, &source.data)
    }
    pub fn boxed(&self, v: V) -> V {
        self.alloc(Data::Cell(v))
    }
    pub fn store(&self, r: V, v: V) {
        self.write(r, |value| *value = Data::Cell(v))
    }
    pub fn unbox(&self, r: V) -> V {
        self.read(r, |value| {
            if let Data::Cell(v) = value {
                *v
            } else {
                unreachable!()
            }
        })
    }
    #[inline]
    pub fn slots<const N: usize>(&self, source: &[V]) -> Slots<N> {
        self.pool.borrow_mut().slots.copy(source)
    }
    pub fn function(&self, body: Code, captures: &[V], receiver: V) -> V {
        self.alloc(Data::Function(body, self.slots(captures), receiver))
    }
    pub fn capture(&self, f: V, i: usize) -> V {
        self.read(f, |d| {
            if let Data::Function(_, values, _) = d {
                values[i]
            } else {
                unreachable!()
            }
        })
    }
    pub fn native(&self, name: &'static str) -> V {
        *self
            .natives
            .borrow_mut()
            .entry(name)
            .or_insert_with(|| self.alloc(Data::Native(name)))
    }
    pub fn is_function(&self, f: V) -> bool {
        f.is_ref()
            && self.read(f, |d| {
                matches!(d, Data::Function(..) | Data::Native(_) | Data::Bound(..))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weak_chains_keep_only_reachable_keys_and_strings() {
        let h = Heap::new();
        let table = h.collection_new("WeakMap", &[]).unwrap();
        let start = h.object(&[]);
        let next = h.object(&[]);
        let key = "test:dynamic-target:43";
        let tag = h.str(key);
        h.collection_call(table, "set", &[next, tag]).unwrap();
        h.collection_call(table, "set", &[start, next]).unwrap();
        let collect = |roots: &[V]| {
            for _ in 0..32768 {
                h.object(&[]);
            }
            h.collect(roots);
        };
        collect(&[table, start]);
        assert_eq!(h.collection_len(table), 2);
        assert_eq!(h.collection_call(table, "get", &[next]), Ok(tag));
        assert_eq!(h.text(tag).as_ref(), key);
        collect(&[table]);
        assert_eq!(h.collection_len(table), 0);
        assert!(!h.strings.borrow().contains(key));
        // 同一个槽位重新分配之后不能复用旧的关联。
        for _ in 0..32770 {
            let fresh = h.object(&[]);
            if fresh == start {
                assert_eq!(h.collection_call(table, "has", &[fresh]), Ok(V::F));
                return;
            }
        }
        panic!("expected to reuse a collected key slot");
    }
}
