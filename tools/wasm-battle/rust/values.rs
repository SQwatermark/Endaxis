use super::*;
use std::rc::Rc;

// 切面和跨作用域赋值共享不可变计算来源，原变量后续的改写不会改变历史值。
#[derive(Default, Clone)]
pub struct Cell {
    pub number: f64,
    pub calculation: Calculation,
}

#[derive(Clone, Default)]
pub enum Calculation {
    #[default]
    None,
    Initial {
        skill: usize,
        key: usize,
    },
    Derived(Rc<Expression>),
}

#[derive(Clone, Copy)]
pub struct Factor {
    pub base: f64,
    pub multiplier: f64,
    pub extra: f64,
    pub intensity: Option<f64>,
    unit: bool,
}

pub struct Expression {
    pub factor: Option<Factor>,
    source: Source,
}
enum Source {
    Setting {
        column: usize,
        value: f64,
        arts: f64,
    },
    Operation {
        pc: usize,
        a: f64,
        b: f64,
        result: f64,
        left: Calculation,
        right: Calculation,
    },
}

impl Factor {
    fn multiply(mut self, other: f64) -> Self {
        if self.unit {
            self.base = other;
            self.unit = false
        } else {
            self.extra *= other
        }
        self
    }
    fn combine(
        op: MathOp,
        left: Option<Self>,
        right: Option<Self>,
        a: f64,
        b: f64,
    ) -> Option<Self> {
        match (op, left, right) {
            (MathOp::Assign, _, rhs) => rhs,
            (MathOp::Multiply, Some(f), None) => Some(f.multiply(b)),
            (MathOp::Multiply, None, Some(f)) => Some(f.multiply(a)),
            (MathOp::Divide, Some(mut f), None) if b != 0. => {
                f.extra /= b;
                Some(f)
            }
            _ => None,
        }
    }
}
impl Calculation {
    pub fn factor(&self) -> Option<Factor> {
        match self {
            Self::Derived(expr) => expr.factor,
            _ => None,
        }
    }
    pub fn setting(
        column: usize,
        value: f64,
        arts: f64,
        intensity: Option<f64>,
        unit: bool,
    ) -> Self {
        Self::Derived(Rc::new(Expression {
            factor: Some(Factor {
                base: value,
                multiplier: arts,
                extra: 1.,
                unit,
                intensity,
            }),
            source: Source::Setting {
                column,
                value,
                arts,
            },
        }))
    }
    pub fn operation(
        pc: usize,
        op: MathOp,
        a: f64,
        b: f64,
        result: f64,
        left: Self,
        right: Self,
    ) -> Self {
        let factor = Factor::combine(op, left.factor(), right.factor(), a, b);
        Self::Derived(Rc::new(Expression {
            factor,
            source: Source::Operation {
                pc,
                a,
                b,
                result,
                left,
                right,
            },
        }))
    }
}

impl World {
    pub fn calculation(&self, c: Context, board: &Board, operand: Value) -> Calculation {
        match operand {
            Value::Variable { key, .. } => self
                .lookup(c, board, key)
                .map_or(Calculation::None, |cell| cell.calculation),
            _ => Calculation::None,
        }
    }
}

impl Engine<'_> {
    // 命中时才将相关表达式按后序输出，操作数中的位标识区分左、右来源。
    pub fn describe(&mut self, calc: &Calculation) -> Result {
        if matches!(calc, Calculation::None) {
            return Ok(());
        }
        let mut pending = vec![(calc, false)];
        let mut count = 0;
        while let Some((node, visited)) = pending.pop() {
            count += 1;
            if count > 65536 {
                return Err(Fault::Unsupported("damage calculation size"));
            }
            match node {
                Calculation::None => {}
                Calculation::Initial { skill, key } => emit!(self, InitialValue, *skill, *key),
                Calculation::Derived(expr) => match &expr.source {
                    Source::Setting {
                        column,
                        value,
                        arts,
                    } => emit!(self, TableValue, *column, *value, *arts),
                    Source::Operation {
                        pc,
                        a,
                        b,
                        result,
                        left,
                        right,
                    } => {
                        let l = !matches!(left, Calculation::None);
                        let r = !matches!(right, Calculation::None);
                        if visited {
                            emit!(self, Computed, *pc, *a, *b, *result, l as u8, r as u8)
                        } else {
                            pending.push((node, true));
                            if r {
                                pending.push((right, false))
                            }
                            if l {
                                pending.push((left, false))
                            }
                        }
                    }
                },
            }
        }
        Ok(())
    }
}
