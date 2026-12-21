//! 单实例、单会话。源码转为 Rust 函数，调用中没有宿主回调。
//! 两端只交换完整的输入或结果数据，不传入可执行代码、内部对象或任意内存地址。
#![recursion_limit = "1024"]
mod collections;
mod rule_bridge;
#[path = "../../shared/rules.rs"]
mod rules;
mod battle {
    pub mod abilities;
    pub mod action_step;
    pub mod actions;
    pub mod attributes;
    pub mod buffs;
    pub mod control;
    pub mod damage;
    pub mod dilation;
    pub mod enemies;
    pub mod entities;
    pub mod events;
    pub mod frame;
    pub mod lifecycle;
    pub mod projectiles;
    pub mod receipts;
    pub mod resources;
    pub mod schedule;
    pub mod skills;
    pub mod targets;
    pub mod timeline;
    pub mod timers;
    pub mod values;
}
mod attribute_bridge;
mod bindings;
mod buff_tick;
mod builtins;
mod checkpoint;
mod driver;
#[path = "../../compiled/kernel.rs"]
mod generated;
mod heap;
mod lifecycle_bridge;
mod objects;
mod records;
mod state_fields;
mod step_bridge;
mod strings;
mod wire;

use collections::Collection;
use heap::{Data, Heap, V};
use objects::{Callback, Method, ARRAY_RECEIVER, TABLE_RECEIVER};
use std::cell::RefCell;

type R = Result<V, V>;

// 仅约束一次保留在堆中的临时对象数量。跨边界仍是一次 dispatch。
const FRAME_BATCH: u32 = 512;

#[inline]
fn arg(args: &[V], i: usize) -> V {
    args.get(i).copied().unwrap_or(V::U)
}

#[derive(Default)]
struct Interface {
    input: Vec<u8>,
    output: Vec<u8>,
    failed: bool,
    live: Option<(Heap, generated::Session)>,
}

impl Interface {
    fn run(&mut self, open: bool) -> usize {
        let (heap, mut session) = if open {
            (Heap::new(), None)
        } else if let Some(session) = self.live.take() {
            (session.0, Some(session.1))
        } else {
            (Heap::new(), None)
        };
        self.output.clear();
        let result = heap.decode(&self.input).and_then(|payload| {
            if open {
                session = Some(generated::initialize(&heap, payload, FRAME_BATCH)?);
                Ok(())
            } else if let Some(driver) = session.as_mut() {
                loop {
                    let reply = driver.dispatch(&heap, payload)?;
                    if reply != V::U {
                        break heap.encode_into(reply, &mut self.output);
                    }
                    heap.collect_session(driver, payload);
                }
            } else {
                Err(heap.error("Initialize the kernel before sending commands"))
            }
        });
        self.failed = result.is_err();
        if let Err(err) = result {
            if heap.encode_into(err, &mut self.output).is_err() {
                heap.encode_into(heap.str("Unable to return kernel error"), &mut self.output)
                    .unwrap();
            }
        }
        self.live = session.map(|mut session| {
            heap.collect_session(&mut session, V::U);
            (heap, session)
        });
        self.output.as_ptr() as usize
    }
}

thread_local! {
    static SESSION: RefCell<Interface> = RefCell::new(Interface::default());
}

#[no_mangle]
pub extern "C" fn alloc_input(len: usize) -> usize {
    SESSION.with_borrow_mut(|s| {
        s.input.resize(len, 0);
        s.input.as_mut_ptr() as usize
    })
}
#[no_mangle]
pub extern "C" fn initialize() -> usize {
    SESSION.with_borrow_mut(|s| s.run(true))
}
#[no_mangle]
pub extern "C" fn dispatch() -> usize {
    SESSION.with_borrow_mut(|s| s.run(false))
}
#[no_mangle]
pub extern "C" fn output_len() -> usize {
    SESSION.with_borrow(|s| s.output.len())
}
#[no_mangle]
pub extern "C" fn failed() -> bool {
    SESSION.with_borrow(|s| s.failed)
}
