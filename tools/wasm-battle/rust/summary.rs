//! 结果投影只需要结算数据。活动对象、Buff、冷却和随机状态始终保留在 Battle 内。
use super::{output::Field, Vitals, World};

macro_rules! summary {
    ($(struct $ty:ident { $($key:ident: $field:ty),+ $(,)? })*) => {
        $(
            #[derive(Clone, Debug, PartialEq)]
            pub struct $ty { $(pub $key: $field,)+ }
            impl Field for $ty {
                fn write(self, out:&mut Vec<f64>) { $(self.$key.write(out);)+ }
                fn read(fields:&mut &[f64]) -> Self {
                    Self { $($key:<$field>::read(fields),)+ }
                }
            }
        )*
        pub(crate) const LAYOUT: &str = concat!(
            $("[\"", stringify!($ty), "\"",
                $(",[\"",stringify!($key),"\",\"",stringify!($field),"\"]",)+ "]\n",)*
        );
        #[cfg(target_arch="wasm32")]
        #[used]
        #[link_section="endaxis.summary"]
        static DESCRIPTION:[u8;LAYOUT.len()]=*LAYOUT.as_bytes().first_chunk().unwrap();
    }
}

summary! {
    struct VitalState {
        health: f64,
        max_health: f64,
        poise: f64,
        max_poise: f64,
        broken: bool,
    }
    struct OperatorEnergy {
        energy: f64,
        max_energy: f64,
        allowed_energy: Option<Vec<usize>>,
    }
    struct BattleSummary {
        frame: i32,
        damage: f64,
        hits: usize,
        sp: f64,
        returned_sp: f64,
        recovery_pause: f64,
        dash_spent: f64,
        dash_overdraft: bool,
        members: Vec<OperatorEnergy>,
        enemies: Vec<VitalState>,
    }
}

impl From<&Vitals> for VitalState {
    fn from(v: &Vitals) -> Self {
        Self {
            health: v.health,
            max_health: v.max_health,
            poise: v.poise,
            max_poise: v.max_poise,
            broken: v.broken,
        }
    }
}

impl From<&World> for BattleSummary {
    fn from(w: &World) -> Self {
        Self {
            frame: w.frame,
            damage: w.damage,
            hits: w.hits,
            sp: w.sp,
            returned_sp: w.returned,
            recovery_pause: w.pause,
            dash_spent: w.dash.spent,
            dash_overdraft: w.dash.overdraft,
            members: w
                .members
                .iter()
                .map(|m| OperatorEnergy {
                    energy: m.energy,
                    max_energy: m.max_energy,
                    allowed_energy: m.allowed_energy.clone(),
                })
                .collect(),
            enemies: w.enemies.iter().map(VitalState::from).collect(),
        }
    }
}

impl BattleSummary {
    pub fn write_to(self, out: &mut Vec<f64>) {
        out.clear();
        self.write(out);
    }
}
