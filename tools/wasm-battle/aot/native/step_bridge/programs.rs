//! 按编译产物的对象身份复用程序。同一张图在不同调用点和切面中共享定义，
//! 实例的门禁、分支选择、子调用、黑板和结果均不在这里保存。
use super::*;
use crate::{
    battle::{
        actions as sequence,
        targets::Selection,
        values::{Condition as Predicate, Operand, Operation},
    },
    heap::ValueMap,
};

pub(crate) struct Cache<T>(RefCell<ValueMap<T>>);

impl<T> Default for Cache<T> {
    fn default() -> Self {
        Self(RefCell::new(ValueMap::default()))
    }
}

impl<T: Clone> Cache<T> {
    pub(crate) fn get(&self, key: V) -> Option<T> {
        self.0.borrow().get(&key).cloned()
    }

    pub(crate) fn update(&self, key: V, change: impl FnOnce(&mut T)) {
        if let Some(item) = self.0.borrow_mut().get_mut(&key) {
            change(item);
        }
    }

    #[inline]
    pub(crate) fn resolve(&self, key: V, compile: impl FnOnce() -> Result<T, V>) -> Result<T, V> {
        if !key.is_ref() {
            return compile();
        }
        if let Some(item) = self.get(key) {
            return Ok(item);
        }
        // 解析子表达式或宏可以递归进入同一张表。
        let item = compile()?;
        self.0.borrow_mut().insert(key, item.clone());
        Ok(item)
    }

    fn retain(&self, live: &[bool]) {
        self.0.borrow_mut().retain(|source, _| live[source.index()]);
    }
}

/// 只保留从不可变定义直接可达的字段。生成的调用身份和替换产生的新对象
/// 不能放入以原图为键的表；宏替换后的动作以替换结果本身为键。
#[derive(Default)]
pub(crate) struct Programs {
    pub(crate) timelines: Cache<Rc<crate::battle::timeline::Schedule>>,
    pub(crate) steps: Cache<Instruction>,
    pub(crate) values: Cache<ValueOperand>,
    pub(crate) arithmetic: Cache<Arithmetic>,
    pub(crate) columns: Cache<Rc<[Column]>>,
    pub(crate) applications: Cache<Application>,
    pub(crate) requests: Cache<Rc<BuffEntry>>,
    pub(crate) conditions: Cache<PredicatePlan>,
    pub(crate) queries: Cache<Selection<V>>,
}

impl Programs {
    pub(crate) fn retain(&self, live: &[bool]) {
        self.timelines.retain(live);
        self.steps.retain(live);
        self.values.retain(live);
        self.arithmetic.retain(live);
        self.columns.retain(live);
        self.applications.retain(live);
        self.requests.retain(live);
        self.conditions.retain(live);
        self.queries.retain(live);
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ValueOperand {
    pub(crate) expression: V,
    pub(crate) operand: Operand<V>,
}

impl ValueOperand {
    pub(crate) fn key(self) -> V {
        match self.operand {
            Operand::Variable(key) => key,
            _ => V::U,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct PredicatePlan {
    pub(crate) expression: V,
    pub(crate) input: Predicate<V>,
    pub(crate) invokes: Option<bool>,
}

#[derive(Clone, Copy)]
pub(crate) struct Arithmetic {
    pub key: V,
    pub op: V,
    pub operation: Option<Operation>,
    pub left: Option<ValueOperand>,
    pub right: ValueOperand,
}

pub(crate) struct Column {
    pub index: ValueOperand,
    pub row: V,
    pub key: V,
    pub enhancement: Option<Enhancement>,
}
pub(crate) struct Enhancement {
    pub target: V,
    pub a: f64,
    pub b: Option<f64>,
    pub unit: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct Application {
    pub targets: V,
    pub source: V,
    pub buffs: V,
    pub count: V,
    pub attach_to_skill: bool,
    pub by_action: bool,
    pub child: bool,
    pub inherit_groups: bool,
    pub delayed_key: V,
    pub inherit_cast: bool,
    pub extra: bool,
    pub icon: V,
}

pub(crate) struct BuffEntry {
    pub identity: V,
    pub enhancements: V,
    pub numeric: Box<[(V, ValueOperand)]>,
    pub strings: Box<[(V, V)]>,
    pub copies: Box<[(V, V)]>,
}

#[derive(Clone, Copy)]
pub(crate) enum InitialData {
    Kind,
    EmptyList,
    EmptyReference,
    Disabled,
    Counter,
    RegistrationList,
}

/// 初值形状从 createOperationData 的返回记录编译。数组每次创建，不能跨节点复用。
#[derive(Clone, Copy)]
pub(crate) enum OperationState {
    Stateless,
    Record { layout: u16, initial: InitialData },
}

#[derive(Clone)]
pub(crate) enum Instruction {
    External,
    Projectile,
    Operation {
        domain: Domain,
        state: OperationState,
        anonymous_damage: bool,
    },
    Continuous {
        domain: Domain,
        interval: f32,
    },
    HealthFloor {
        domain: Domain,
        state: OperationState,
        after: V,
    },
    Boundary {
        skills: V,
    },
    Mark {
        method: V,
    },
    Test(Condition<V>),
    Guard {
        condition: V,
        entry: V,
    },
    Branch(Rc<sequence::BranchPlan<V>>),
    Macro {
        entry: V,
        program: V,
        ids: V,
        args: V,
    },
    Once {
        entry: V,
        key: V,
    },
    Targets {
        parameters: V,
        entry: V,
    },
    Jump {
        condition: V,
        destination: V,
    },
    Animation {
        parameters: V,
        entry: V,
    },
    Repeat {
        rule: Rc<Repeat>,
        entry: V,
    },
    Channel {
        rule: Rc<Channel>,
        target: V,
        entry: V,
    },
    Aura {
        parameters: V,
        enter: V,
        exit: V,
    },
}
