//! 技能动作区间的执行顺序来自 timelineActionExecution.ts。
//! 排序结果和执行端口在绑定时准备。切面只保存调度游标和已进入的区间。
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Progress {
    pub active: Vec<usize>,
    next_pending: usize,
    ended: bool,
}

#[derive(Clone, Copy)]
pub struct Interval {
    pub start: f64,
    pub end: Option<f64>,
    pub source: usize,
}

impl Interval {
    fn ends_by(self, frame: f64) -> bool {
        self.end.unwrap_or(self.start) <= frame
    }
}

pub trait Host {
    type Error;
    /// 仅在这次同步读写期间持有进度。外部动作可以重入本时间轴。
    fn update<T>(&self, visit: impl FnOnce(&mut Progress) -> T) -> T;
    fn reset(&self, index: usize) -> Result<(), Self::Error>;
    fn execute(&self, index: usize) -> Result<(), Self::Error>;
    fn tick(&self, index: usize, delta: f64) -> Result<(), Self::Error>;
    fn end(&self, index: usize) -> Result<(), Self::Error>;
    fn started(&self, index: usize, frame: f64) -> Result<(), Self::Error>;
    fn ended(&self, index: usize, frame: f64) -> Result<(), Self::Error>;
}

/// 声明顺序决定执行次序，起始帧决定何时到期。相同声明的所有施放共用这两张索引。
pub struct Schedule {
    intervals: Box<[Interval]>,
    order: Box<[usize]>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidInterval {
    Start(usize),
    End(usize),
}

impl Schedule {
    pub fn compile(mut intervals: Vec<Interval>) -> Result<Self, InvalidInterval> {
        for (source, item) in intervals.iter_mut().enumerate() {
            if item.start.fract() != 0. {
                return Err(InvalidInterval::Start(source));
            }
            if item
                .end
                .is_some_and(|end| end.fract() != 0. || end < item.start)
            {
                return Err(InvalidInterval::End(source));
            }
            item.source = source;
        }
        intervals.sort_unstable_by(|a, b| {
            a.start
                .partial_cmp(&b.start)
                .unwrap()
                .then(a.source.cmp(&b.source))
        });
        let mut order = vec![0; intervals.len()];
        for (i, item) in intervals.iter().enumerate() {
            order[item.source] = i;
        }
        Ok(Self {
            intervals: intervals.into_boxed_slice(),
            order: order.into_boxed_slice(),
        })
    }
    pub fn by_source(&self) -> &[usize] {
        &self.order
    }
}

pub struct Timeline {
    schedule: Rc<Schedule>,
    starting: Cell<Option<usize>>,
    destination: Cell<Option<f64>>,
}
impl Timeline {
    pub fn bind(schedule: Rc<Schedule>) -> Self {
        Self {
            schedule,
            starting: Cell::new(None),
            destination: Cell::new(None),
        }
    }

    pub fn interval(&self, index: usize) -> Interval {
        self.schedule.intervals[index]
    }

    pub fn complete(&self, host: &impl Host) -> bool {
        host.update(|s| s.next_pending == self.schedule.intervals.len() && s.active.is_empty())
    }

    pub fn reset<H: Host>(&self, host: &H) -> Result<(), H::Error> {
        host.update(|s| {
            s.ended = false;
            s.next_pending = 0;
            s.active.clear();
        });
        self.starting.set(None);
        self.destination.set(None);
        for index in 0..self.schedule.intervals.len() {
            host.reset(index)?;
        }
        Ok(())
    }

    fn end_interval<H: Host>(host: &H, index: usize, frame: f64) -> Result<(), H::Error> {
        host.end(index)?;
        host.ended(index, frame)
    }

    pub fn tick<H: Host>(&self, host: &H, frame: f64, delta: f64) -> Result<(), H::Error> {
        let Some(start) = host.update(|s| {
            if s.ended
                || (s.active.is_empty()
                    && self
                        .schedule
                        .intervals
                        .get(s.next_pending)
                        .map_or(f64::INFINITY, |x| x.start)
                        > frame)
            {
                None
            } else {
                Some(s.next_pending)
            }
        }) else {
            return Ok(());
        };
        let due_end =
            start + self.schedule.intervals[start..].partition_point(|item| item.start <= frame);
        // 到期范围在 Tick 开始时确定；穿插执行的先后仍遵循原配置顺序。
        for &index in self.schedule.order.iter() {
            if host.update(|s| s.ended) {
                break;
            }
            if index >= due_end {
                continue;
            }
            let item = self.schedule.intervals[index];
            if index < start {
                if !host.update(|s| s.active.contains(&index)) {
                    continue;
                }
                host.tick(index, delta)?;
                if item.ends_by(frame)
                    && host.update(|s| {
                        if let Some(pos) = s.active.iter().position(|&x| x == index) {
                            s.active.remove(pos);
                            true
                        } else {
                            false
                        }
                    })
                {
                    Self::end_interval(host, index, frame)?;
                }
                continue;
            }
            let entered = host.update(|s| {
                if index < s.next_pending {
                    return false;
                }
                while s.next_pending < due_end
                    && self.schedule.intervals[s.next_pending].source <= item.source
                {
                    s.next_pending += 1;
                }
                true
            });
            if !entered {
                continue;
            }
            self.starting.set(Some(index));
            host.started(index, frame)?;
            if !host.update(|s| s.ended) {
                host.execute(index)?;
            }
            self.starting.set(None);
            if let Some(end) = self.destination.take() {
                // CastEnd 已同步 End，跳转和 Finish 需要等执行栈返回。
                if !host.update(|s| s.ended) {
                    host.end(index)?;
                }
                host.ended(index, end)?;
            } else {
                // 瞬时动作也保留到下一次访问。
                host.update(|s| s.active.push(index));
            }
        }
        Ok(())
    }

    pub fn jump<H: Host>(&self, host: &H, frame: f64) -> Result<(), H::Error> {
        if self
            .starting
            .get()
            .is_some_and(|i| self.schedule.intervals[i].end.is_none_or(|x| x <= frame))
        {
            self.destination.set(Some(frame));
        }
        let count = host.update(|s| s.active.len());
        for i in (0..count).rev() {
            let due = host.update(|s| {
                let index = *s.active.get(i)?;
                self.schedule.intervals[index]
                    .ends_by(frame)
                    .then(|| s.active.remove(i))
            });
            if let Some(index) = due {
                Self::end_interval(host, index, frame)?;
            }
        }
        host.update(|s| {
            while s.next_pending < self.schedule.intervals.len()
                && self.schedule.intervals[s.next_pending].start < frame
            {
                s.next_pending += 1;
            }
        });
        Ok(())
    }

    pub fn finish<H: Host>(&self, host: &H, frame: f64) -> Result<(), H::Error> {
        if self.starting.get().is_some() {
            self.destination.set(Some(frame));
        }
        host.update(|s| s.next_pending = self.schedule.intervals.len());
        while let Some(index) = host.update(|s| s.active.pop()) {
            Self::end_interval(host, index, frame)?;
        }
        Ok(())
    }

    pub fn end<H: Host>(&self, host: &H, frame: f64) -> Result<(), H::Error> {
        if host.update(|s| {
            if s.ended {
                return true;
            }
            s.ended = true;
            s.next_pending = self.schedule.intervals.len();
            false
        }) {
            return Ok(());
        }
        if let Some(index) = self.starting.get() {
            self.destination.set(Some(frame));
            host.end(index)?;
        }
        let active = host.update(|s| std::mem::take(&mut s.active));
        for index in active {
            Self::end_interval(host, index, frame)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    struct Actions<'a> {
        timeline: &'a Timeline,
        state: RefCell<Progress>,
        events: RefCell<Vec<(&'static str, usize)>>,
        jump: bool,
    }
    impl Host for Actions<'_> {
        type Error = ();
        fn update<T>(&self, f: impl FnOnce(&mut Progress) -> T) -> T {
            f(&mut self.state.borrow_mut())
        }
        fn reset(&self, _: usize) -> Result<(), ()> {
            Ok(())
        }
        fn execute(&self, i: usize) -> Result<(), ()> {
            self.events.borrow_mut().push(("enter", i));
            if i == 0 {
                if self.jump {
                    self.timeline.jump(self, 2.)?;
                } else {
                    self.timeline.end(self, 1.)?;
                }
            }
            self.events.borrow_mut().push(("leave", i));
            Ok(())
        }
        fn tick(&self, i: usize, _: f64) -> Result<(), ()> {
            self.events.borrow_mut().push(("tick", i));
            Ok(())
        }
        fn end(&self, i: usize) -> Result<(), ()> {
            self.events.borrow_mut().push(("end", i));
            Ok(())
        }
        fn started(&self, _: usize, _: f64) -> Result<(), ()> {
            Ok(())
        }
        fn ended(&self, i: usize, _: f64) -> Result<(), ()> {
            self.events.borrow_mut().push(("notify", i));
            Ok(())
        }
    }
    #[test]
    fn instances_share_order_but_never_jump_state() {
        let intervals = [9., 2., 2., 1.]
            .into_iter()
            .enumerate()
            .map(|(source, start)| Interval {
                source,
                start,
                end: None,
            })
            .collect();
        let shared = Rc::new(Schedule::compile(intervals).unwrap());
        assert_eq!(shared.by_source(), [3, 1, 2, 0]);
        let first = Timeline::bind(shared.clone());
        let second = Timeline::bind(shared);
        first.starting.set(Some(2));
        assert_eq!(second.starting.get(), None);
        assert_eq!(second.interval(1).source, 1);
    }

    #[test]
    fn invalid_intervals_report_source_indices() {
        for (start, end, expected) in [
            (0.2, None, InvalidInterval::Start(0)),
            (2., Some(1.), InvalidInterval::End(0)),
            (1., Some(f64::NAN), InvalidInterval::End(0)),
        ] {
            let error = Schedule::compile(vec![Interval {
                source: 0,
                start,
                end,
            }])
            .err();
            assert_eq!(error, Some(expected));
        }
    }

    #[test]
    fn jump_waits_for_execute_and_cast_end_does_not() {
        for jump in [true, false] {
            let timeline = Timeline::bind(Rc::new(
                Schedule::compile(vec![
                    Interval {
                        start: 0.,
                        end: None,
                        source: 0,
                    },
                    Interval {
                        start: 1.,
                        end: None,
                        source: 1,
                    },
                    Interval {
                        start: 2.,
                        end: None,
                        source: 2,
                    },
                ])
                .unwrap(),
            ));
            let host = Actions {
                timeline: &timeline,
                state: RefCell::default(),
                events: RefCell::default(),
                jump,
            };
            timeline.tick(&host, 0., 0.).unwrap();
            if jump {
                assert_eq!(
                    host.events.take(),
                    [("enter", 0), ("leave", 0), ("end", 0), ("notify", 0)]
                );
                timeline.tick(&host, 2., 0.).unwrap();
                assert_eq!(host.events.take(), [("enter", 2), ("leave", 2)]);
                timeline.tick(&host, 3., 0.).unwrap();
                assert_eq!(host.events.take(), [("tick", 2), ("end", 2), ("notify", 2)]);
            } else {
                assert_eq!(
                    host.events.take(),
                    [("enter", 0), ("end", 0), ("leave", 0), ("notify", 0)]
                );
            }
            assert!(timeline.complete(&host));
        }
    }
}
