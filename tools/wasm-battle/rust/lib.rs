//! 实验用独立战斗内核。每个 Wasm 实例有自己的程序、世界、切面和输出缓冲。
//! 只有 load、advance、save 等粗粒度入口。动作执行期间不回调宿主。
use std::cell::RefCell;
#[path = "../shared/rules.rs"]
mod rules;
mod wire;
// 仅在覆盖率构建里统计实际执行的指令，计数不进入战斗状态或切面。
#[cfg(battle_coverage)]
thread_local! {static VISITS:RefCell<Vec<u32>>=const{RefCell::new(Vec::new())};}
#[cfg(battle_coverage)]
#[no_mangle]
pub extern "C" fn visits() -> *const u32 {
    VISITS.with_borrow(|v| v.as_ptr())
}
use wire::program::*;
mod model;
use model::*;

macro_rules! emit {
 ($self:ident, $kind:ident $(,$v:expr)* $(,)?) => {{
   let args:&[f64]=&[$(($v) as f64),*];
   $self.log.extend_from_slice(&[Event::$kind as f64,$self.w.frame as f64,args.len() as f64]);
   $self.log.extend_from_slice(args);
 }};
}
mod values;
use values::*;
mod actions;
mod buffs;
mod combo;
mod control;
mod cooldowns;
mod damage;
mod infliction;
mod objects;
mod party;
mod poise;
mod projectiles;
mod timeline;
use timeline::*;
mod skills;
mod tags;
mod time;
mod world;

struct Engine<'a> {
    p: &'a Program,
    w: &'a mut World,
    log: &'a mut Vec<f64>,
    active: Vec<(usize, usize)>,
    processing: usize,
    depth: u32,
}

#[derive(Default)]
struct Session {
    input: Vec<f64>,
    program: Option<Program>,
    world: World,
    events: Vec<f64>,
    snapshot: Vec<f64>,
    cuts: Vec<Option<World>>,
}
thread_local! { static SESSION:RefCell<Session>=RefCell::new(Session::default()); }

#[no_mangle]
pub extern "C" fn abi() -> u32 {
    ABI
}

#[no_mangle]
pub extern "C" fn reserve(words: usize) -> *mut f64 {
    SESSION.with_borrow_mut(|s| {
        s.input.resize(words, 0.);
        s.input.as_mut_ptr()
    })
}
#[no_mangle]
pub extern "C" fn load() {
    SESSION.with_borrow_mut(|s| {
        let program = wire::read(&s.input);
        #[cfg(battle_coverage)]
        VISITS.with_borrow_mut(|v| *v = vec![0; program.code.len()]);
        s.world = World::new(&program);
        s.program = Some(program);
        s.cuts.clear();
        s.events.clear();
        s.snapshot.clear();
    })
}
#[no_mangle]
pub extern "C" fn reset() {
    SESSION.with_borrow_mut(|s| {
        s.world = World::new(s.program.as_ref().unwrap());
        s.events.clear()
    })
}
#[no_mangle]
pub extern "C" fn retime(index: usize, frame: i32) -> i32 {
    SESSION.with_borrow_mut(|s| {
        let w = &mut s.world;
        let t = &w.timing;
        if index < w.next
            || index >= t.len()
            || frame < w.frame
            || (w.started && w.frame == frame)
            || frame > s.program.as_ref().unwrap().end
            || (index > 0 && frame <= t[index - 1])
            || (index + 1 < t.len() && frame >= t[index + 1])
        {
            return -1;
        }
        w.timing[index] = frame;
        0
    })
}
#[no_mangle]
pub extern "C" fn advance(stop: i32) -> i32 {
    SESSION.with_borrow_mut(|s| {
        let p = s.program.as_ref().unwrap();
        if stop < s.world.frame || stop > p.end {
            return -1;
        }
        s.events.clear();
        let mut engine = Engine {
            p,
            w: &mut s.world,
            log: &mut s.events,
            active: Vec::new(),
            processing: 0,
            depth: 0,
        };
        match engine.advance(stop) {
            Ok(()) => s.events.len() as i32,
            Err(Fault::Rule(id)) => {
                s.events.clear();
                s.events
                    .extend_from_slice(&[s.world.frame as f64, id as f64]);
                -2
            }
            Err(Fault::Unsupported(reason)) => {
                s.events.clear();
                s.events.push(s.world.frame as f64);
                s.events.extend(reason.bytes().map(|v| v as f64));
                s.events.push(0.);
                -3
            }
        }
    })
}
#[no_mangle]
pub extern "C" fn output() -> *const f64 {
    SESSION.with_borrow(|s| s.events.as_ptr())
}
#[no_mangle]
pub extern "C" fn status() -> usize {
    SESSION.with_borrow_mut(|s| {
        s.snapshot.clear();
        s.world.inspect(&mut s.snapshot);
        s.snapshot.len()
    })
}
#[no_mangle]
pub extern "C" fn view() -> *const f64 {
    SESSION.with_borrow(|s| s.snapshot.as_ptr())
}
// 切面只复制可变状态和排程。只读程序、历史回执与临时动作调用栈均不进入切面。
#[no_mangle]
pub extern "C" fn save() -> usize {
    SESSION.with_borrow_mut(|s| {
        let slot = s
            .cuts
            .iter()
            .position(Option::is_none)
            .unwrap_or(s.cuts.len());
        if slot == s.cuts.len() {
            s.cuts.push(None)
        }
        s.cuts[slot] = Some(s.world.clone());
        slot
    })
}
#[no_mangle]
pub extern "C" fn restore(slot: usize) {
    SESSION.with_borrow_mut(|s| {
        s.world.clone_from(s.cuts[slot].as_ref().unwrap());
        s.events.clear()
    })
}
#[no_mangle]
pub extern "C" fn release(slot: usize) {
    SESSION.with_borrow_mut(|s| s.cuts[slot] = None)
}
