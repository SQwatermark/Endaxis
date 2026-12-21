//! 主会话按排程提交首帧、后续输入帧和空档。空档只复用输入端口，战斗仍逐帧推进。
#[derive(Clone, Copy)]
pub struct Input<T> {
    pub frame: i64,
    pub value: T,
}

pub struct Schedule<T> {
    inputs: Box<[Input<T>]>,
    next: usize,
}

/// 技能输入阶段先固定本帧就绪集合。提交期间可以中断待处理的组，但不能加入第二段。
#[derive(Clone, Copy)]
pub enum Source<G> {
    Fixed,
    Group(G),
    Continuation,
}

pub struct Candidate<T, G> {
    pub frame: f64,
    pub order: f64,
    pub input: T,
    pub source: Source<G>,
}

impl<T, G> Candidate<T, G> {
    pub fn sort(entries: &mut [Self]) {
        // 递归使用锚点顺序，手选紧凑排列使用正无穷。同序保持原有的声明顺序。
        entries.sort_by(|a, b| {
            a.frame
                .partial_cmp(&b.frame)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    a.order
                        .partial_cmp(&b.order)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        })
    }
}

/// 原有连续组只在首段被接受时进入活动集合。组号就是声明顺序。
pub enum Transition {
    Stop,
    Complete,
    Activate,
    Continue,
}

pub fn group_transition(accepted: bool, next: usize, count: usize) -> Transition {
    if !accepted {
        Transition::Stop
    } else if next == count {
        Transition::Complete
    } else if next == 1 {
        Transition::Activate
    } else {
        Transition::Continue
    }
}

pub trait Runtime<T> {
    type Error;
    fn pending(&self) -> Result<bool, Self::Error>;
    fn submit(&self, input: Option<T>, initial: bool) -> Result<(), Self::Error>;
    fn empty(&self, count: i64) -> Result<(), Self::Error>;
}

impl<T: Copy> Schedule<T> {
    pub fn bind(inputs: Vec<Input<T>>, next: usize) -> Self {
        Self {
            inputs: inputs.into_boxed_slice(),
            next,
        }
    }

    pub fn advance<R: Runtime<T>>(
        &mut self,
        host: &R,
        mut frame: i64,
        end: i64,
        initial: bool,
    ) -> Result<(), R::Error> {
        if initial {
            let current = self.inputs.get(self.next).filter(|i| i.frame == frame);
            host.submit(current.map(|i| i.value), true)?;
            if current.is_some() {
                self.next += 1;
            }
        }
        while frame < end {
            let entry = self.inputs.get(self.next);
            let due = entry.filter(|item| item.frame == frame + 1);
            if due.is_none() && !host.pending()? {
                let through = entry.map_or(end, |i| end.min(i.frame - 1));
                host.empty(through - frame)?;
                frame = through;
                continue;
            }
            host.submit(due.map(|i| i.value), false)?;
            if due.is_some() {
                self.next += 1;
            }
            frame += 1;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[derive(Default)]
    struct Inputs {
        pending: Cell<bool>,
        calls: RefCell<Vec<(bool, Option<u8>, i64)>>,
    }
    impl Runtime<u8> for Inputs {
        type Error = ();
        fn pending(&self) -> Result<bool, ()> {
            Ok(self.pending.get())
        }
        fn submit(&self, input: Option<u8>, initial: bool) -> Result<(), ()> {
            self.calls.borrow_mut().push((initial, input, 0));
            self.pending.set(input == Some(1));
            Ok(())
        }
        fn empty(&self, count: i64) -> Result<(), ()> {
            self.calls.borrow_mut().push((false, None, count));
            Ok(())
        }
    }

    #[test]
    fn initial_frame_continuation_and_empty_ranges_are_distinct() {
        let mut schedule = Schedule::bind(
            vec![
                Input {
                    frame: -1,
                    value: 1,
                },
                Input { frame: 6, value: 2 },
            ],
            0,
        );
        let host = Inputs::default();
        schedule.advance(&host, -1, -1, true).unwrap();
        schedule.advance(&host, -1, 4, false).unwrap();
        schedule.advance(&host, 4, 7, false).unwrap();
        assert_eq!(
            *host.calls.borrow(),
            vec![
                (true, Some(1), 0),
                (false, None, 0),
                (false, None, 4),
                (false, None, 1),
                (false, Some(2), 0),
                (false, None, 1)
            ]
        );
    }
}
