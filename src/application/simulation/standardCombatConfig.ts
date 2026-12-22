import type { GameDataRepository } from '../../core/game-data/gameDataRepository';
import type { CompileScenarioRuntimeAssemblyOptions } from '../../core/compiler/compileScenarioRuntimeAssembly';
import { GameplayTagPredefine } from '../../core/combat/tags/gameplayTagPredefine';
import { MechanicAdapterRegistry } from '../../core/scenarioMechanics/mechanicCompiler';
import { contingencyContractMechanicAdapter } from '../../data/contingencyContract/contingencyContractAdapter';
import {
  battleCommandMappingConfig,
  createNativeDashTimingProgram,
  createNativePlungingAttackMotion,
} from '../../data/combat/battleCommandMappingCatalog';
import { GAMEPLAY_TAG_PREDEFINE } from '../../data/combat/gameplayTagPredefine.generated';
import { timeDilationRuntimeConfig } from '../../data/combat/timeDilationConfig';
import { skillInputTiming, skillSettingResources } from '../../data/combat/skillSettings';
import { GAMEPLAY_MISC_SETTING } from '../../data/combat/movementSettingCatalog.generated';

export function standardMechanics() {
  return new MechanicAdapterRegistry([contingencyContractMechanicAdapter]);
}

/** 正式游戏数据对应的属性、技力和终结技能量规则。 */
export function standardScenarioOptions(repository: GameDataRepository) {
  return {
    index: repository,

    resources: {
      // 未取得账号的 ServerGameVarDashEnergyLimit；只记录相对消耗和返还，不把全局最大值当账号余额。
      sharedSpGain: { baseGainEfficiency: skillSettingResources.atbGainEfficiency },
      spRecoveryPauseDuration: skillSettingResources.atbRecoverInterval,
      ultimateEnergySystemUnlocked: true,
      normalSkillUltimateEnergy: {
        selfGainPerSp: skillSettingResources.atbConsumedDefaultUspGainSelf,
        otherGainPerSp: skillSettingResources.atbConsumedDefaultUspGainOther,
      },
    },
    mechanicAdapters: standardMechanics(),
  } satisfies CompileScenarioRuntimeAssemblyOptions;
}

/** 输入与时钟参数从同一份游戏配置解析，与执行器及战斗实例无关。 */
export function standardCombatRules() {
  return {
    comboSkillPendingInterval: skillSettingResources.comboSkillPendingInterval,
    skillAvailabilityTags: new GameplayTagPredefine(GAMEPLAY_TAG_PREDEFINE),
    dashTiming: createNativeDashTimingProgram(),
    controlSwitchCooldownSeconds: GAMEPLAY_MISC_SETTING.switchCenterCooldownSeconds,
    skillButtonTiming: skillInputTiming,
    normalSkillCacheSeconds: battleCommandMappingConfig.defaultCacheTimes[3],
    attackCacheSeconds: {
      normal: battleCommandMappingConfig.defaultCacheTimes[0],
      dash: battleCommandMappingConfig.attackCacheTimeInDash,
      perfectDodge: battleCommandMappingConfig.attackCacheTimeInPerfectDodge,
    },
    plungingAttackMotion: createNativePlungingAttackMotion(),
    timeDilation: {
      config: timeDilationRuntimeConfig,
    },
  };
}
