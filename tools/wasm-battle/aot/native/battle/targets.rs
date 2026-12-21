//! 目标身份和命中候选。目标组默认保留顺序和重复项，只有明确的集合操作才去重。

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Target<Id> {
    Operator(Id),
    Enemy(Id),
    Ability(f64),
    Point(f64),
    God,
}

/// 编译后的查询节点仅持有输入端口。队伍、持有者和目标组均从本次动作上下文读取。
#[derive(Clone, Copy)]
pub enum Selection<T> {
    God,
    Context(T),
    Input,
    Owner,
    Source,
    Caster,
    BattleMain,
    Archery,
    Distance {
        targets: T,
        center: T,
        threshold: T,
        operator: T,
    },
    Tags(T),
    Buff {
        targets: T,
        query: T,
        required: T,
    },
    AbilitySource(T),
    FactionHitBox(T),
    PartSource(T),
    Soul(T),
    EntityTarget(T),
    Limit {
        targets: T,
        count: T,
    },
    Exclude {
        targets: T,
        excluded: T,
    },
    Intersection {
        targets: T,
        parents: T,
    },
    Smart {
        owner: T,
        by_buff: bool,
    },
    EnemiesByTags,
    Projectiles,
    Team {
        controlled: bool,
        exclude_owner: bool,
        owner: T,
    },
    Point {
        owner: T,
        direction: T,
        center: T,
    },
    Main(T),
    Spawned {
        owner: T,
        same_cast: bool,
        entities_only: bool,
    },
    Unsupported,
}

#[derive(Clone, Copy)]
pub enum InvalidIdentity {
    EmptyEnemy,
    InvalidAbility,
}

pub fn enemy_prefix(id: &str) -> bool {
    id == "enemy" || id.starts_with("enemy:")
}

pub fn valid_enemy(id: &str) -> bool {
    id == "enemy"
        || id.strip_prefix("enemy:").is_some_and(|tail| {
            // String.trim 包含 BOM，不包含 U+0085。
            !tail
                .trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}')
                .is_empty()
        })
}

pub fn decode<T>(id: T, name: &str) -> Result<Target<T>, InvalidIdentity> {
    if enemy_prefix(name) {
        return if valid_enemy(name) {
            Ok(Target::Enemy(id))
        } else {
            Err(InvalidIdentity::EmptyEnemy)
        };
    }
    if name == "god-entity" {
        return Ok(Target::God);
    }
    if let Some(digits) = name.strip_prefix("ability-entity:") {
        if !digits.is_empty()
            && !digits.starts_with('0')
            && digits.bytes().all(|c| c.is_ascii_digit())
        {
            let value = digits
                .parse::<u64>()
                .map_err(|_| InvalidIdentity::InvalidAbility)?;
            if value > 9_007_199_254_740_991 {
                return Err(InvalidIdentity::InvalidAbility);
            }
            return Ok(Target::Ability(value as f64));
        }
    }
    Ok(Target::Operator(id))
}

/// 同帧标记以后者为准。指定敌人不可用时，回到第一轨开始扫描。
pub fn main_target<T: Copy + Eq, E>(
    order: impl Iterator<Item = T> + Clone,
    switches: impl Iterator<Item = Result<(f64, T), E>>,
    frame: f64,
    mut present: impl FnMut(T, Option<usize>) -> Result<bool, E>,
) -> Result<Option<T>, E> {
    let mut preferred = order.clone().next();
    let mut latest = f64::NEG_INFINITY;
    for marker in switches {
        let (at, target) = marker?;
        if at <= frame && at >= latest {
            preferred = Some(target);
            latest = at;
        }
    }
    if let Some(id) = preferred {
        if order.clone().any(|candidate| candidate == id) && present(id, None)? {
            return Ok(Some(id));
        }
    }
    for (index, id) in order.enumerate() {
        if present(id, Some(index))? {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Faction {
    Good,
    Bad,
    Neutral,
    Invalid,
    Unknown,
}

pub fn hostile(source: Faction, target: Faction) -> bool {
    use Faction::*;
    match source {
        Good => matches!(target, Bad | Neutral),
        Bad => matches!(target, Good | Neutral),
        Neutral => matches!(target, Good | Bad),
        Invalid | Unknown => target == Invalid,
    }
}

pub enum Mark {
    Any,
    Anti,
    Ally,
}

pub fn unmarkable<E>(
    source: Faction,
    target: Faction,
    mut check: impl FnMut(Mark) -> Result<bool, E>,
) -> Result<bool, E> {
    Ok(check(Mark::Any)?
        || (hostile(source, target) && check(Mark::Anti)?)
        || (hostile(target, source) && check(Mark::Ally)?))
}

/// 已排除可独立受击的部位。优先选择明确输入且可阻挡的部位，其次选主体。
/// 主体不在候选中时，唯一可阻挡的部位优先，否则保留组中第一项。
pub struct Part<Id> {
    pub part: Target<Id>,
    pub body: Target<Id>,
    pub blocks: bool,
}

pub fn blocked_targets<Id: Copy + Eq>(
    targets: &[Target<Id>],
    input: Option<Target<Id>>,
    parts: &[Part<Id>],
) -> Vec<Target<Id>> {
    let mut removed = Vec::new();
    for (i, head) in parts.iter().enumerate() {
        let body = head.body;
        if parts[..i].iter().any(|p| p.body == body) {
            continue;
        }
        let group = || parts[i..].iter().filter(move |p| p.body == body);
        let body_present = targets.contains(&body);
        let selected = if let Some(explicit) = group().find(|p| p.blocks && Some(p.part) == input) {
            explicit.part
        } else if body_present {
            body
        } else {
            let mut blockers = group().filter(|p| p.blocks);
            match (blockers.next(), blockers.next()) {
                (Some(only), None) => only.part,
                _ => head.part,
            }
        };
        if body_present && selected != body {
            removed.push(body);
        }
        removed.extend(group().map(|p| p.part).filter(|&part| part != selected));
    }
    removed
}

/// 先求所有干员的真实最低比例，再按原生容差挑出同一优先级。不能用两两近似比较做排序。
pub fn lowest_ratio<T: Copy>(values: &[(T, f64)], earlier: impl Fn(T, T) -> bool) -> Option<T> {
    let mut min = f64::INFINITY;
    for &(_, ratio) in values {
        if ratio.is_nan() {
            return None;
        }
        min = min.min(ratio);
    }
    let mut selected = None;
    for &(id, value) in values {
        if value - min < 0.001 && selected.is_none_or(|current| earlier(id, current)) {
            selected = Some(id);
        }
    }
    selected
}

pub fn valid_count(count: f64) -> bool {
    (0.0..=9_007_199_254_740_991.0).contains(&count) && count.trunc() == count
}

pub fn count_changed(old: f64, count: f64) -> bool {
    (old as f32 - count as f32).abs() > 0.00001_f32
}
