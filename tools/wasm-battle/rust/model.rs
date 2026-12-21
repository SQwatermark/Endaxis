use super::*;
pub const DT: f64 = 1. / 30.;
pub const EPS: f64 = 0.00001;
pub const NONE: usize = usize::MAX;
pub const ENEMY: usize = 0;
const POINT: usize = 1 << 30;
pub fn is_point(i: usize) -> bool {
    (POINT..NONE).contains(&i)
}

#[derive(Debug)]
pub enum Fault {
    Rule(usize),
    Unsupported(&'static str),
}
pub type Result<T = ()> = std::result::Result<T, Fault>;

// 发起者、执行宿主和归属技能可以是三个对象。正编号表示 Buff，负编号表示能力实体。
// 0 表示操作本身，origin 引用静态来源（装备/被动）或用 cast 解析到玩家操作。
#[derive(Clone, Copy, Default, Debug)]
pub struct Context {
    pub source: usize,
    pub owner: usize,
    pub input: usize,
    pub cast: usize,
    pub skill: usize,
    pub origin: usize,
    pub producer: i32,
}
impl Context {
    pub fn actor(id: usize) -> Self {
        Self {
            owner: id,
            source: id,
            input: ENEMY,
            ..Self::default()
        }
    }
}
#[derive(Default, Clone, Copy)]
pub struct Payload {
    pub skill_id: usize,
    pub layers: usize,
    pub physical: usize,
    pub requested: f64,
    pub actual: f64,
    pub sp_type: usize,
    pub sp_method: usize,
    pub cast: usize,
    pub source: usize,
    pub hit: usize,
    pub element: usize,
    pub category: usize,
    pub effect: usize,
    pub target: usize,
}

#[derive(Default, Clone)]
pub struct Board(Vec<(usize, Cell)>);
impl Board {
    pub fn lookup(&self, key: usize) -> Option<Cell> {
        self.0.iter().find(|a| a.0 == key).map(|a| a.1.clone())
    }
    pub fn assign(&mut self, key: usize, cell: Cell) {
        match self.0.iter_mut().find(|a| a.0 == key) {
            Some(entry) => entry.1 = cell,
            None => self.0.push((key, cell)),
        }
    }
    pub fn extend(&mut self, extra: &Board) {
        for (key, c) in &extra.0 {
            self.assign(*key, c.clone())
        }
    }
    pub fn defaults(items: &[Assignment], skill: usize) -> Self {
        let mut board = Self(Vec::with_capacity(items.len()));
        for a in items {
            let n = board.read(a.value);
            board.assign(
                a.key,
                Cell {
                    number: n,
                    calculation: if skill == 0 {
                        Calculation::None
                    } else {
                        Calculation::Initial { skill, key: a.key }
                    },
                },
            )
        }
        board
    }
    pub fn read(&self, value: Value) -> f64 {
        match value {
            Value::Number { value } => value,
            Value::Variable {
                key,
                fallback,
                negate,
            } => {
                let v = self.lookup(key).map_or(fallback, |c| c.number);
                if negate {
                    -v
                } else {
                    v
                }
            }
        }
    }
}
#[derive(Default, Clone)]
pub struct Scope {
    pub tag_actions: Vec<(usize, usize, usize)>,
    pub snapshots: Vec<(usize, std::rc::Rc<damage::AttackSnapshot>)>,
    pub board: Board,
    pub groups: Vec<(usize, Vec<usize>)>,
    pub successor: usize,
    pub links: Vec<(usize, usize, usize)>,
    pub clocks: Vec<(usize, usize)>,
    pub hidden: Vec<usize>,
    pub payload: Payload,
    pub burst: usize,
    pub mappings: Vec<(usize, usize)>,
    pub allowed: Vec<(usize, usize)>,
    pub interval: usize,
    pub jump: Option<i32>,
    pub waiting: Vec<(usize, usize, bool)>,
    pub channels: Vec<Channel>,
    pub once: Vec<usize>,
    pub hit: bool,
    pub interruptible: bool,
    pub interrupted: bool,
    pub overrides: Vec<(usize, usize, bool)>,
}
#[derive(Clone)]
pub struct Channel {
    pub pc: usize,
    pub interval: usize,
    pub input: usize,
    pub frame: Option<i32>,
    pub elapsed: f32,
    pub scans: usize,
    pub targets: Vec<(usize, i32, f32)>,
}
impl Scope {
    pub fn group(&mut self, key: usize, values: Vec<usize>) {
        if let Some(pair) = self.groups.iter_mut().find(|p| p.0 == key) {
            pair.1 = values
        } else {
            self.groups.push((key, values))
        }
    }
}
#[derive(Clone)]
pub struct Cast {
    pub ctx: Context,
    pub scope: Scope,
    pub timeline: Timeline,
    pub paid: bool,
    pub boundary: bool,
    pub began: i32,
    // 同一投射物的每个回调拥有独立的技能宿主。
    pub callback: Option<usize>,
}
#[derive(Default, Clone, Copy)]
pub struct GrantInfo {
    pub global: usize,
    pub parent: usize,
    pub icon: usize,
    pub physical: usize,
}
#[derive(Clone)]
pub struct PartyEffect {
    pub id: usize,
    pub key: usize,
    pub remaining: f64,
    pub children: Vec<usize>,
}
#[derive(Clone)]
pub struct Buff {
    pub modifier_order: usize,
    pub timeline: Option<Box<Timeline>>,
    pub global: usize,
    pub affix: usize,
    pub lifetime_cast: usize,
    pub id: usize,
    pub owner: usize,
    pub def: usize,
    pub ctx: Context,
    pub scope: Scope,
    pub remaining: f64,
    pub next: f64,
    pub interval: f64,
    pub limit: usize,
    pub count: i32,
    pub layers: usize,
    pub priority: f64,
    pub enabled: bool,
    pub finishing: bool,
    pub dead: bool,
    pub started: bool,
    pub registered: bool,
    pub parent: usize,
    pub shields: Vec<f64>,
    pub mods: Vec<f64>,
    pub types: Vec<(usize, usize)>,
}
#[derive(Clone)]
pub struct Flight {
    pub pc: usize,
    pub end: f64,
    pub elapsed: f64,
    pub active: bool,
    pub marked: bool,
    pub did_hit: bool,
    pub schedule: Vec<(f64, usize)>,
    pub next: usize,
    pub targets: Vec<usize>,
    pub inherited: Board,
}
#[derive(Clone)]
pub struct Object {
    pub id: usize,
    pub def: usize,
    pub ctx: Context,
    pub board: Board,
    pub ending: Option<f64>,
    pub lifetime: f64,
    pub remaining: f64,
    pub shot: Option<Box<Flight>>,
    pub last_buff: usize,
}
#[derive(Clone, Default)]
pub struct AttackChain {
    pub target: usize,
    pub committed: bool,
    pub offset: usize,
    pub trigger: usize,
    pub remaining: f64,
    pub countdown: bool,
}
#[derive(Clone, Default)]
pub struct Member {
    pub replacements: Vec<(usize, usize, usize)>,
    pub energy: f64,
    pub board: Board,
    pub last_buff: usize,
    pub chain: AttackChain,
}
#[derive(Clone)]
pub struct Dilation {
    pub id: usize,
    pub curve: usize,
    pub elapsed: f64,
    pub ctx: Context,
    pub target: usize,
    pub scale: f64,
    pub ignored: Vec<usize>,
    pub duration: f64,
    pub influence: f64,
}
#[derive(Clone)]
pub struct Window {
    pub seq: usize,
    pub skill: usize,
    pub frames: f64,
    pub input: usize,
    pub trigger: usize,
    pub assign: Option<Board>,
}
#[derive(Clone)]
pub struct Candidates {
    pub owner: usize,
    pub opened: i32,
    pub windows: Vec<Window>,
}
#[derive(Clone)]
pub struct Marker {
    pub cooldown: bool,
    pub owner: usize,
    pub key: usize,
    pub remaining: f64,
    pub global: bool,
}
#[derive(Clone)]
pub struct Cooldown {
    pub owner: usize,
    pub skill: usize,
    pub order: usize,
    pub period: f64,
    pub frames: f64,
    pub start: i32,
}
#[derive(Default, Clone)]
pub struct World {
    pub tags: tags::EntityTags,
    pub frame: i32,
    pub next_control: usize,
    pub started: bool,
    pub presentation: bool,
    pub main: usize,
    pub next: usize,
    pub timing: Vec<i32>,
    pub sp: f64,
    pub returned: f64,
    pub pause: f64,
    pub hp: f64,
    pub poise: f64,
    pub seed: u32,
    pub recovery: f64,
    pub vulnerability: usize,
    pub finisher: usize,
    pub non_returned: Vec<f64>,
    pub members: Vec<Member>,
    pub enemy_buff: usize,
    pub skills: Vec<Cast>,
    pub objects: Vec<Object>,
    pub buffs: Vec<Buff>,
    pub clocks: Vec<Dilation>,
    pub global: Vec<Dilation>,
    pub cooldowns: Vec<Cooldown>,
    pub ignore_global: Vec<usize>,
    pub markers: Vec<Marker>,
    pub party: Vec<PartyEffect>,
    pub next_party: usize,
    pub affixes: Vec<usize>,
    pub pending: Vec<Candidates>,
    pub window_serial: usize,
    pub combo_boards: Vec<Board>,
    pub next_modifier: usize,
    pub next_point: usize,
    pub next_object: usize,
    pub next_buff: usize,
    pub next_clock: usize,
    pub damage: f64,
    pub hits: usize,
}

impl World {
    pub fn new(p: &Program) -> Self {
        Self {
            frame: p.initial,
            main: p.first,
            sp: p.sp,
            returned: p.returned,
            pause: p.paused,
            hp: p.hp,
            poise: p.poise,
            seed: p.seed,
            members: p
                .actors
                .iter()
                .map(|a| Member {
                    energy: a.energy,
                    board: Board::defaults(&a.board, 0),
                    ..Member::default()
                })
                .collect(),
            combo_boards: p
                .combos
                .iter()
                .map(|v| Board::defaults(&v.initial, 0))
                .collect(),
            timing: p.inputs.iter().map(|v| v.frame).collect(),
            non_returned: vec![0.; p.inputs.len()],
            next_object: p.actors.len(),
            ..Self::default()
        }
    }
    pub fn inspect(&self, out: &mut Vec<f64>) {
        out.extend([
            self.frame as f64,
            self.sp,
            self.returned,
            self.pause,
            self.hp,
            self.poise,
            self.main as f64,
            self.next as f64,
            self.seed as f64,
            self.hits as f64,
            self.damage,
            self.members.len() as f64,
        ]);
        out.extend(self.members.iter().map(|a| a.energy));
        out.push(self.skills.len() as f64);
        for c in &self.skills {
            out.extend([
                c.ctx.owner as f64,
                c.ctx.skill as f64,
                c.ctx.cast as f64,
                c.timeline.local,
                c.paid as u8 as f64,
            ])
        }
        out.push(self.objects.len() as f64);
        for o in &self.objects {
            let (elapsed, active) = o
                .shot
                .as_ref()
                .map_or((0., false), |s| (s.elapsed, s.active));
            out.extend([
                o.id as f64,
                o.def as f64,
                o.ctx.cast as f64,
                o.remaining,
                elapsed,
                active as u8 as f64,
            ])
        }
        out.push(self.buffs.len() as f64);
        for b in &self.buffs {
            out.extend([
                b.id as f64,
                b.def as f64,
                b.owner as f64,
                b.layers as f64,
                b.remaining,
                b.enabled as u8 as f64,
                b.dead as u8 as f64,
            ])
        }
        out.push(self.pending.iter().map(|q| q.windows.len()).sum::<usize>() as f64);
        for q in &self.pending {
            for a in &q.windows {
                out.extend([a.seq as f64, q.owner as f64, a.skill as f64, a.frames])
            }
        }
        out.push(self.cooldowns.len() as f64);
        for a in &self.cooldowns {
            out.extend([a.owner as f64, a.skill as f64, a.frames])
        }
        out.push(self.global.len() as f64);
        for a in &self.global {
            out.extend([a.id as f64, a.ctx.source as f64, a.scale])
        }
        out.push(self.buffs.iter().map(|b| b.shields.len()).sum::<usize>() as f64);
        for b in &self.buffs {
            for amount in &b.shields {
                out.extend([b.id as f64, *amount])
            }
        }
        out.push(self.clocks.len() as f64);
        for d in &self.clocks {
            out.extend([d.id as f64, d.target as f64, d.scale])
        }
    }
    // 刷新属性会重新注册修正。计算用注册顺序，面板明细仍按 Buff 实例展示。
    pub fn active_modifiers(&self, owner: usize) -> Vec<usize> {
        let mut list: Vec<_> = self
            .buffs
            .iter()
            .enumerate()
            .filter(|(_, b)| b.owner == owner && b.enabled && !b.dead && !b.mods.is_empty())
            .map(|(i, _)| i)
            .collect();
        list.sort_unstable_by_key(|&i| self.buffs[i].modifier_order);
        list
    }
    pub fn object(&self, who: usize) -> Option<&Object> {
        self.objects.iter().find(|e| e.id == who)
    }
    pub fn exists(&self, who: usize) -> bool {
        // 木桩血量耗尽不会改变出场状态。显式退场由场景生命周期控制。
        who <= self.members.len() || is_point(who) || self.object(who).is_some()
    }
    pub fn point(&mut self) -> usize {
        self.next_point += 1;
        POINT + self.next_point
    }
    pub fn number(&self, target: usize, key: usize) -> Option<Cell> {
        if target == 0 {
            return None;
        }
        if let Some(m) = self.members.get(target - 1) {
            return m.board.lookup(key);
        }
        self.object(target)?.board.lookup(key)
    }
    pub fn lookup(&self, c: Context, b: &Board, key: usize) -> Option<Cell> {
        b.lookup(key)
            .or_else(|| self.number(c.owner, key))
            .or_else(|| self.number(c.source, key))
    }
    pub fn read(&self, c: Context, b: &Board, v: Value) -> f64 {
        match v {
            Value::Number { value } => value,
            Value::Variable {
                key,
                fallback,
                negate,
            } => {
                let x = self.lookup(c, b, key).map_or(fallback, |v| v.number);
                if negate {
                    -x
                } else {
                    x
                }
            }
        }
    }
    pub fn buff_number(&mut self, owner: usize) -> usize {
        let n = if owner == ENEMY {
            &mut self.enemy_buff
        } else if owner <= self.members.len() {
            &mut self.members[owner - 1].last_buff
        } else {
            &mut self
                .objects
                .iter_mut()
                .find(|e| e.id == owner)
                .unwrap()
                .last_buff
        };
        *n += 1;
        *n
    }
    pub fn random(&mut self) -> f64 {
        self.seed = self.seed.wrapping_add(0x6d2b79f5);
        let mut x = self.seed;
        x = (x ^ (x >> 15)).wrapping_mul(x | 1);
        x ^= x.wrapping_add((x ^ (x >> 7)).wrapping_mul(x | 61));
        ((x ^ (x >> 14)) as f64) / 4294967296.
    }
}
