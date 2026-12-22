/** 场景编译结果与模拟输入规则。这里的定义不持有本场战斗的 Buff、事件监听或动作执行器。 */
import type {
  CompiledComboSkillConditionProgram,
  CompiledOperatorInitializationProgram,
  CompiledOperatorPassiveProgram,
  CompiledOperatorUpgradeEventProgram,
  CompiledSkillCooldownProgram,
  CompiledSkillProgram,
  CompiledSkillSlotGroup,
  ResolvedAbilityEntityDefinition,
  ResolvedSkillBuffDefinition,
} from './combatProgram';
import type { CompiledEquipmentContribution } from './compileEquipment';
import type { ResolvedOperatorPanel } from './resolveOperatorPanel';
import type { ConsumableDefinition } from '../game-data/consumableDefinition';
import type { EnemyRank } from '../game-data/enemyRank';
import type {
  ComboSkillPriority,
  DamageElement,
  OperatorRole,
  OperatorWeaponType,
  OperatorPlayerActionModeDefinition,
  OperatorPlayerActionRoutes,
} from '../game-data/operatorDefinition';
import type { PlayerDamageDefenderSnapshot } from '../combat/damage/playerActiveDamageInput';
import type { EnemyLifecycleProgram } from '../combat/enemies/enemyLifecycle';
import type { EnemyTargetSelection } from '../combat/enemies/enemyTargetSelection';
import type { CombatResourceSnapshot } from '../combat/resources/combatResources';
import type {
  SkillInputGroup,
  ScheduledConsumableUseInput,
  ScheduledDodgeInput,
  ScheduledExternalCombatEventInput,
  ScheduledSkillInput,
} from '../combat/inputs/combatInputs';

/** 一个干员按原生技能定义顺序进入运行时的完整程序。 */
export interface CombatOperatorProgram extends CombatOperatorIdentity {
  readonly pickups?: ReadonlyMap<string, { group: string; skillId: string; sequenceIndex: number }>;
  readonly plungingAttack?: {
    readonly startSkillId: string;
    readonly endSkillId: string;
    readonly startDurationSeconds: number;
    readonly endDurationSeconds: number;
    readonly downSpeed?: number;
  };
  readonly operatorId: string;
  readonly skills: readonly CompiledSkillProgram[];
  /** 时间轴施放身份与固定技能定义的显式绑定；定义本身不携带单次施放状态。 */
  readonly skillCasts?: readonly CombatSkillCastProgram[];
  /** 完整定义中的未放置技能；只供原生 CastSkill/换槽等内部路由启动。 */
  readonly definitionSkillPrograms?: readonly CompiledSkillProgram[];
  /** 中心 Dash 状态使用的隐藏技能与入场 Buff；不属于时间轴可放置技能目录。 */
  readonly dodgeProgram?: {
    readonly skillId: string;
    readonly dashBuffs: readonly {
      readonly buffId: string;
      readonly blackboard: Readonly<Record<string, number | string>>;
    }[];
  };
  /** 单独装配冷却而不加载全部技能时使用。完整场景直接从定义读取冷却。 */
  readonly skillCooldownPrograms?: readonly CompiledSkillCooldownProgram[];
  /** 与技能等级解耦的干员附属 Buff 蓝图；不含任何单次模拟实例状态。 */
  readonly buffDefinitions?: Readonly<Record<string, ResolvedSkillBuffDefinition>>;
  /** Buff 生命周期直接引用的、同样与技能等级解耦的能力实体闭包。 */
  readonly abilityEntityDefinitions?: Readonly<Record<string, ResolvedAbilityEntityDefinition>>;
  /** 原生技能槽的基础及替换成员；与技能库展示组、成员是否可见无关。 */
  readonly skillSlotGroups?: readonly CompiledSkillSlotGroup[];
  /** 四类语义动作的显式技能请求路由；运行时不得从技能库分组恢复。 */
  readonly playerActionRoutes?: OperatorPlayerActionRoutes;
  readonly playerActionModes?: readonly OperatorPlayerActionModeDefinition[];
  /** 构筑启用的养成初始化行为；在 Buff 生命周期装配后执行一次。 */
  readonly initializationPrograms?: readonly CompiledOperatorInitializationProgram[];
  /** 构筑启用的常驻被动；按声明顺序在战斗装配完成后启用一次。 */
  readonly passivePrograms?: readonly CompiledOperatorPassiveProgram[];
  /** 构筑启用的养成事件监听器；按养成声明顺序注册到数据动作阶段。 */
  readonly upgradeEventPrograms?: readonly CompiledOperatorUpgradeEventProgram[];
  /** 原生连携条件按干员注册，同一技能的多个技能块共用。 */
  readonly comboConditionPrograms?: readonly CompiledComboSkillConditionProgram[];
  /** 同一干员有多个连携目标时的原生选择策略。当前运行时保留该配置，尚未按此评分。 */
  readonly comboConditionPriority?: ComboSkillPriority;
  /** 已按当前构筑等级和装备者主副属性解析的静态装备贡献。 */
  readonly equipmentContributions?: readonly CompiledEquipmentContribution[];
  /** 场景编译入口提供的静态面板；底层运行时单元测试可按需省略。 */
  readonly panel?: ResolvedOperatorPanel;
  /** 已由场景编译器从静态构筑条件求值；运行时只负责在技能创建前安装。 */
  readonly initialEntityBlackboard?: Readonly<Record<string, number | string>>;
}

export interface CombatSkillCastProgram {
  readonly castId: string;
  readonly program: CompiledSkillProgram;
}

/** 敌人实例的静态输入，可编辑属性来自存档。 */
export interface CombatEnemyProgram {
  readonly birthBuffs?: {
    readonly definitions: Readonly<Record<string, ResolvedSkillBuffDefinition>>;
    readonly applications: readonly {
      readonly buffId: string;
      readonly blackboard: Readonly<Record<string, number>>;
    }[];
  };
  readonly id?: string;
  readonly lifecycle?: EnemyLifecycleProgram;
  readonly source:
    | { readonly kind: 'prefab'; readonly enemyId: string; readonly level: number }
    | {
        readonly kind: 'stage';
        readonly stageId: string;
        readonly enemyId: string;
        readonly templateId: string;
        readonly level: number;
      }
    | { readonly kind: 'custom'; readonly level: number };
  readonly rank: EnemyRank;
  readonly health: number;
  readonly superArmor: number;
  readonly defenderAttributes: PlayerDamageDefenderSnapshot;
  readonly stagger: {
    readonly maximum: number;
    readonly knotThresholds: readonly number[];
    readonly knotBreakDurationFrames: number;
    readonly brokenDurationFrames: number;
    readonly finisherSpRecovery: number;
  };
}

export type EnemyPrograms = ReadonlyMap<string, CombatEnemyProgram>;

/** 首轨用于默认展示和汇总。技能目标按当前在场情况另行查询。 */
export function firstCombatEnemy(programs: EnemyPrograms): [string, CombatEnemyProgram] {
  const first = programs.entries().next();
  if (first.done) throw new Error('battle requires at least one enemy');
  return first.value;
}

/** 场景编译器提供的战斗输入。 */
export interface CombatRuntimeScenarioOptions {
  readonly enemyTargeting?: EnemyTargetSelection;
  readonly enemyAutomaticDeath?: boolean;
  readonly automaticPickup?: boolean;
  readonly resources: CombatResourceSnapshot;
  /** 按轨道顺序保存每名敌人的初始属性与生命周期。 */
  readonly enemyPrograms: EnemyPrograms;
  /** 顺序应来自已解析队伍/实体启动结果，装配器不会自行排序。 */
  readonly operators: readonly CombatOperatorProgram[];
  /** 空队时由主敌人承载场景开场动作，不需要构造临时干员。 */
  readonly sceneInitialization?: {
    readonly programs: readonly CompiledOperatorInitializationProgram[];
    readonly buffDefinitions: Readonly<Record<string, ResolvedSkillBuffDefinition>>;
  };
  /** 完整队伍槽位数量，包含未配置干员的空槽。 */
  readonly squadSlotCount?: number;
  /** 当前版本可主动使用的物品目录；物品输入只引用稳定 ID。 */
  readonly consumables?: readonly ConsumableDefinition[];
  readonly consumableUses?: readonly ScheduledConsumableUseInput[];
  readonly dodgeInputs?: readonly ScheduledDodgeInput[];
  readonly inputs?: readonly ScheduledSkillInput[];
  /** 正式连续组由锚点启动，其余成员按实际块边界逐段开始。 */
  readonly skillInputGroups?: readonly SkillInputGroup[];
  /** 时间轴显式输入的受击事实；不执行敌方伤害或生命扣减。 */
  readonly externalEvents?: readonly ScheduledExternalCombatEventInput[];
  /** 场景的初始主控、自动切换规则与手动切人排程；不是切面状态。 */
  readonly operatorControl?: OperatorControlConfiguration;
}

/** 一次模拟的固定配置，随装配传递，不写入战斗切面。 */
export interface OperatorControlConfiguration {
  readonly initialOperatorId: string | null;
  readonly automaticSwitches: boolean;
  readonly scheduledSwitches: readonly {
    readonly frame: number;
    readonly operatorId: string | null;
  }[];
}

/** 按实体读取干员的静态身份，动作不能从伤害元素或技能种类反推这些字段。 */
export interface CombatOperatorIdentity {
  /** 原始轨道对应的零基队伍槽位；不能用过滤空轨后的干员顺序代替。 */
  readonly squadSlotIndex?: number;
  /** CharacterTable.profession 的一一映射；仅职业筛选实际出现时要求提供。 */
  readonly operatorRole?: OperatorRole;
  readonly weaponType?: OperatorWeaponType;
  /** CharacterTable.charTypeId 的一一映射；仅角色类型筛选实际出现时要求提供。 */
  readonly element?: DamageElement;
  /** CharacterTable.charTypeId 原字符串，不从技能或展示属性推断。 */
  readonly characterTypeId?: string;
}
