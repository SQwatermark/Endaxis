//! 原生状态与其余自动翻译代码间的字段视图。读写同一个对象，不保留镜像副本。
use super::{
    battle::{
        action_step::Status,
        lifecycle::BuffFinishReason,
        skills::{Frame, Phase},
    },
    generated::keys,
    Data, V,
};

pub(super) trait Field: Sized {
    fn encode(self) -> V;
    fn decode(value: V) -> Option<Self>;
    // 标量没有指向其他对象的引用，可以直接复制。
    fn visit(&self, _f: &mut impl FnMut(V)) {}
    fn remap(&mut self, _f: &mut impl FnMut(V) -> Result<V, V>) -> Result<(), V> {
        Ok(())
    }
}

impl Field for bool {
    fn encode(self) -> V {
        V::bool(self)
    }

    fn decode(value: V) -> Option<Self> {
        match value {
            V::T => Some(true),
            V::F => Some(false),
            _ => None,
        }
    }
}

impl Field for f64 {
    fn encode(self) -> V {
        V::num(self)
    }

    fn decode(value: V) -> Option<Self> {
        value.is_num().then(|| value.number())
    }
}

impl Field for u32 {
    fn encode(self) -> V {
        V::num(self as f64)
    }

    fn decode(value: V) -> Option<Self> {
        let n = f64::decode(value)?;
        (n == n as u32 as f64).then_some(n as u32)
    }
}

impl<T: Field> Field for Option<T> {
    fn visit(&self, f: &mut impl FnMut(V)) {
        if let Some(value) = self {
            value.visit(f);
        }
    }

    fn remap(&mut self, f: &mut impl FnMut(V) -> Result<V, V>) -> Result<(), V> {
        if let Some(value) = self {
            value.remap(f)?;
        }
        Ok(())
    }

    fn encode(self) -> V {
        self.map_or(V::NULL, Field::encode)
    }

    fn decode(value: V) -> Option<Self> {
        if value == V::NULL {
            Some(None)
        } else {
            T::decode(value).map(Some)
        }
    }
}

impl Field for Frame {
    fn encode(self) -> V {
        self.0.map_or(V::U, V::num)
    }
    fn decode(v: V) -> Option<Self> {
        if v == V::U {
            Some(Frame(None))
        } else {
            Some(Frame(Some(f64::decode(v)?)))
        }
    }
}

impl Field for Phase {
    fn encode(self) -> V {
        match self {
            Self::Ready => keys::READY,
            Self::Casting => keys::CASTING,
            Self::Ended => keys::ENDED,
        }
    }
    fn decode(v: V) -> Option<Self> {
        match v {
            keys::READY => Some(Self::Ready),
            keys::CASTING => Some(Self::Casting),
            keys::ENDED => Some(Self::Ended),
            _ => None,
        }
    }
}

impl Field for BuffFinishReason {
    fn encode(self) -> V {
        match self {
            Self::Lifetime => keys::LIFETIME,
            Self::Ignite => keys::IGNITE,
            Self::Early => keys::EARLY,
            Self::Dispelled => keys::DISPELLED,
            Self::Absorbed => keys::ABSORBED,
            Self::Other => keys::OTHER,
        }
    }

    fn decode(value: V) -> Option<Self> {
        Some(match value {
            keys::LIFETIME => Self::Lifetime,
            keys::IGNITE => Self::Ignite,
            keys::EARLY => Self::Early,
            keys::DISPELLED => Self::Dispelled,
            keys::ABSORBED => Self::Absorbed,
            keys::OTHER => Self::Other,
            _ => return None,
        })
    }
}

fn assign<T: Field>(slot: &mut T, value: V) -> bool {
    let Some(typed) = T::decode(value) else {
        return false;
    };
    *slot = typed;
    true
}

// 读写、枚举、回收和切面复制共用字段表，保持 TS 状态工厂的字段顺序。
macro_rules! state_fields {
    ($($kind:ident { $($key:path => $field:ident),+ $(,)? })+) => {
        pub(super) fn is_state(data:&Data)->bool {
            matches!(data, $(Data::$kind(_))|+)
        }
        pub(super) fn copied(data:&Data)->Option<Data> {
            match data {
                $(Data::$kind(state) => Some(Data::$kind(state.clone())),)+
                _ => None,
            }
        }
        pub(super) fn visit(data:&Data,mut f:impl FnMut(V)) {
            match data {
                $(Data::$kind(state) => { $(state.$field.visit(&mut f);)+ },)+
                _ => unreachable!("not a battle state"),
            }
        }
        pub(super) fn remap(data:&mut Data,mut f:impl FnMut(V)->Result<V,V>)->Result<(),V> {
            match data {
                $(Data::$kind(state) => { $(state.$field.remap(&mut f)?;)+ },)+
                _ => unreachable!("not a battle state"),
            }
            Ok(())
        }
        pub(super) fn keys(data: &Data) -> &'static [V] {
            match data {
                $(Data::$kind(_) => &[$($key),+],)+
                _ => &[],
            }
        }

        pub(super) fn read(data: &Data, key: V) -> Option<V> {
            match data {
                $(Data::$kind(state) => match key {
                    $($key => Some(state.$field.encode()),)+
                    _ => None,
                },)+
                _ => None,
            }
        }

        pub(super) fn write(data: &mut Data, key: V, value: V) -> bool {
            match data {
                $(Data::$kind(state) => match key {
                    $($key => assign(&mut state.$field, value),)+
                    _ => false,
                },)+
                _ => false,
            }
        }
    };
}

state_fields! {
    Clock { keys::FRAME => frame }
    GlobalDilation {
        keys::ID => id,
        keys::DURATION_SECONDS => duration_seconds,
        keys::ELAPSED_SECONDS => elapsed_seconds,
        keys::SLOT => slot,
        keys::PRIORITY => priority,
        keys::CURRENT_SCALE => current_scale,
        keys::ACTIVE => active,
    }
    EntityDilation {
        keys::ID => id,
        keys::ENTITY_ID => entity_id,
        keys::DURATION_SECONDS => duration_seconds,
        keys::ELAPSED_SECONDS => elapsed_seconds,
        keys::SLOT => slot,
        keys::PRIORITY => priority,
        keys::CURRENT_SCALE => current_scale,
        keys::ACTIVE => active,
        keys::CURVE_ID => curve_id,
        keys::LIFETIME_USES_GLOBAL_SCALE => lifetime_uses_global_scale,
    }
    ScaleInheritance {
        keys::SOURCE_ID => source_id,
        keys::INHERITED_SCALE => inherited_scale,
        keys::SOURCE_FINAL_SCALE => source_final_scale,
        keys::SOURCE_IGNORES_GLOBAL => source_ignores_global,
    }
    Resources {
        keys::DASH_ENERGY => dash_energy,
        keys::SP => sp,
        keys::MAX_SP => max_sp,
        keys::RETURNED_SP => returned_sp,
        keys::SP_RECOVERY_PER_SECOND => sp_recovery_per_second,
        keys::SP_RECOVERY_PAUSE_DURATION => sp_recovery_pause_duration,
        keys::SP_RECOVERY_PAUSE_REMAINING => sp_recovery_pause_remaining,
        keys::ULTIMATE_ENERGY_SYSTEM_UNLOCKED => ultimate_energy_system_unlocked,
        keys::NORMAL_SKILL_ULTIMATE_ENERGY => normal_skill_ultimate_energy,
        keys::SQUAD => squad,
        keys::OPERATORS => operators,
        keys::BASE_ULTIMATE_RECOVERY_RESTRICTIONS => base_ultimate_recovery_restrictions,
        keys::ULTIMATE_RECOVERY_RESTRICTION_HANDLES => ultimate_recovery_restriction_handles,
        keys::NEXT_ULTIMATE_RECOVERY_RESTRICTION_HANDLE => next_ultimate_recovery_restriction_handle,
        keys::SHARED_SP_GAIN_MODIFIERS => shared_sp_gain_modifiers,
        keys::SHARED_SP_RECOVERY_MODIFIERS => shared_sp_recovery_modifiers,
    }
    Vitals {
        keys::HEALTH => health,
        keys::POISE => poise,
        keys::POISE_IMMUNE => poise_immune,
        keys::MAX_HEALTH => max_health,
        keys::MAX_POISE => max_poise,
        keys::POISE_KNOT_THRESHOLDS => poise_knot_thresholds,
        keys::POISE_RECOVERY_TIME => poise_recovery_time,
        keys::POISE_RECOVERY_TIME_MULTIPLIER => poise_recovery_time_multiplier,
        keys::POISE_BROKEN_END_TIME => poise_broken_end_time,
        keys::STOP_POISE_RECOVERY => stop_poise_recovery,
        keys::HAS_POISE_BROKEN_TAG => has_poise_broken_tag,
        keys::POISE_RECOVERY_TIMER => poise_recovery_timer,
        keys::POISE_BROKEN_END_TIMER => poise_broken_end_timer,
        keys::HEALTH_FLOORS => health_floors,
        keys::NEXT_HEALTH_FLOOR_ID => next_health_floor_id,
    }
    Ability {
        keys::PLUNGING_ATTACK => plunging_attack,
        keys::SKILL_SLOT_REPLACEMENTS => skill_slot_replacements,
        keys::NEXT_SKILL_SLOT_REPLACEMENT_ID => next_skill_slot_replacement_id,
        keys::PLAYER_ACTION_MODE_ACTIVATIONS => player_action_mode_activations,
        keys::NEXT_PLAYER_ACTION_MODE_ACTIVATION_ID => next_player_action_mode_activation_id,
        keys::BEFORE_CAST_STARTS => before_cast_starts,
        keys::OPERABLE_BOUNDARIES => operable_boundaries,
        keys::NATIVE_SKILL_TYPE_BY_SKILL_ID => native_skill_type_by_skill_id,
        keys::SKILL_SLOT_GROUPS => skill_slot_groups,
        keys::ACTIVE_PLAYER_ACTION_MODE_BY_LAYER => active_player_action_mode_by_layer,
        keys::PLAYER_ACTION_MODE_LAYER_ORDER => player_action_mode_layer_order,
        keys::BUFF_BASIC_ATTACK_MAPPINGS => buff_basic_attack_mappings,
        keys::NEXT_BASIC_ATTACK_MAPPING_ID => next_basic_attack_mapping_id,
        keys::MODE_MAPPING_REVISION => mode_mapping_revision,
        keys::OVERRIDE_MULTI_DASH_LIMIT => override_multi_dash_limit,
        keys::MOVEMENT_GAIT_ACTION_COUNT => movement_gait_action_count,
        keys::SKILL_MOVEMENT_GAIT_LIMIT => skill_movement_gait_limit,
        keys::COMBO_OFFSET_TARGET_SKILL_KEY => combo_offset_target_skill_key,
        keys::COMBO_OFFSET_MODIFIER => combo_offset_modifier,
        keys::COMBO_OFFSET_RECORDED_SKILL_KEY => combo_offset_recorded_skill_key,
        keys::CURRENT_SKILL_KEY => current_skill_key,
        keys::POST_SKILL_CAST_REQUEST => post_skill_cast_request,
    }
    Clocks {
        keys::ENTITY_SCALE_INHERITANCE => inheritance,
        keys::GLOBAL_INSTANCES => globals,
        keys::ENTITY_INSTANCES => entities,
        keys::IGNORE_GLOBAL_TIME_SCALE_ENTITY_IDS => ignores,
        keys::NEXT_INSTANCE_ID => next_instance,
        keys::GLOBAL_SCALED_TIME => global_time,
        keys::ENTITY_SCALED_TIMES => entity_times,
    }
    Timer {
        keys::PERIOD => period,
        keys::REMAINING => remaining,
        keys::PASSED => passed,
    }
    Skill {
        keys::NEXT_INPUT_REGISTRATION_ID => next_input_registration_id,
        keys::ALLOWED_NEXT_SKILL_PACKS => allowed_next_skill_packs,
        keys::BASIC_ATTACK_MAPPINGS => basic_attack_mappings,
        keys::HAS_OUTPUT_DAMAGE_BATTLE => has_output_damage_battle,
        keys::TARGET_CONTEXT => target_context,
        keys::PREPARED => prepared,
        keys::ATTACHED_BUFFS => attached_buffs,
        keys::STATE => phase,
        keys::PASSED_FRAMES => passed_frames,
        keys::CAST_START_FRAME => cast_start_frame,
        keys::APPLIED_COST => applied_cost,
        keys::ATTEMPTED_COST => attempted_cost,
        keys::NON_RETURNED_SP_COST => non_returned_sp_cost,
        keys::SKILL_CAST_ID => skill_cast_id,
        keys::INHERITED_SKILL_CAST_INFO => inherited_skill_cast_info,
        keys::INPUT_TARGETS => input_targets,
        keys::FORCE_TIMELINE_PAYMENT => force_timeline_payment,
        keys::PREPARATION_CAST => preparation_cast,
        keys::REACHED_OPERABLE_BOUNDARY_FRAME => reached_operable_boundary_frame,
        keys::EXECUTED_EXCLUSIVE_CALLBACK => executed_exclusive_callback,
        keys::OPERABLE_BOUNDARY_CANDIDATE_FRAME => operable_boundary_candidate_frame,
        keys::OPERABLE_BOUNDARY_CANDIDATE_SKILL_IDS => operable_boundary_candidate_skill_ids,
    }
    ActionNode {
        keys::ID => id,
        keys::DATA => data,
        keys::STATE => status,
        keys::EXECUTE_RESULT => executed,
        keys::EXECUTION_PERMITTED => permitted,
    }
    Lifecycle {
        keys::AFFIX_SKILL_CAST_ID => affix_skill_cast_id,
        keys::PASSED_TIME => passed_time,
        keys::REMAINING_DURATION => remaining_duration,
        keys::TIMED_GROWTH_PERIOD => timed_growth_period,
        keys::TIMED_GROWTH_REMAINING => timed_growth_remaining,
        keys::STARTED => started,
        keys::ENABLED => enabled,
        keys::FINISHED => finished,
        keys::FINISHING => finishing,
        keys::TIME_PAUSED => time_paused,
        keys::FINISHABLE => finishable,
        keys::APPLIED_TAGS => applied_tags,
        keys::APPLIED_EXTEND_TAGS => applied_extend_tags,
        keys::FINISH_REASON => finish_reason,
        keys::RELEASED => released,
        keys::RECYCLED => recycled,
        keys::ENHANCE_COUNT => enhance_count,
    }
    Trigger {
        keys::INTERVAL_SECONDS => interval_seconds,
        keys::REMAINING_SECONDS => remaining_seconds,
        keys::REMAINING_COUNT => remaining_count,
    }
}

impl Field for V {
    fn visit(&self, f: &mut impl FnMut(V)) {
        f(*self);
    }
    fn remap(&mut self, f: &mut impl FnMut(V) -> Result<V, V>) -> Result<(), V> {
        *self = f(*self)?;
        Ok(())
    }
    fn encode(self) -> V {
        self
    }
    fn decode(v: V) -> Option<Self> {
        Some(v)
    }
}

impl Field for Status {
    fn encode(self) -> V {
        match self {
            Self::Pending => keys::PENDING,
            Self::Started => keys::STARTED,
            Self::Ticking => keys::TICKING,
            Self::Ended => keys::ENDED,
        }
    }
    fn decode(v: V) -> Option<Self> {
        Some(match v {
            keys::PENDING => Self::Pending,
            keys::STARTED => Self::Started,
            keys::TICKING => Self::Ticking,
            keys::ENDED => Self::Ended,
            _ => return None,
        })
    }
}
