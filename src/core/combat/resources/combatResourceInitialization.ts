/** 从用户配置快照校验并建立共享资源数据。 */
import { projectInitialCombatResources } from './combatResourceProjection';
import type { GameplayTag } from '../tags/gameplayTags';
import type { CombatResourceSnapshot } from './combatResources';
import type { CombatResourceState, OperatorResources } from '../state/environmentState';

export function createCombatResourceState(snapshot: CombatResourceSnapshot): CombatResourceState {
  const { dashEnergy, squad } = projectInitialCombatResources(snapshot);
  const operators = new Map<string, OperatorResources>();
  const baseUltimateRecoveryRestrictions = new Map<string, ReadonlySet<GameplayTag> | null>();
  for (const member of squad) {
    operators.set(member.operatorId, member);
    baseUltimateRecoveryRestrictions.set(
      member.operatorId,
      member.allowedUltimateEnergyRecoveryTags === null
        ? null
        : new Set(member.allowedUltimateEnergyRecoveryTags),
    );
  }
  return {
    dashEnergy,
    sp: snapshot.sp,
    maxSp: snapshot.maxSp,
    returnedSp: snapshot.returnedSp,
    spRecoveryPerSecond: snapshot.spRecovery.valuePerSecond,
    spRecoveryPauseDuration: snapshot.spRecovery.pauseDuration,
    spRecoveryPauseRemaining: snapshot.spRecovery.pauseRemaining,
    ultimateEnergySystemUnlocked: snapshot.ultimateEnergySystemUnlocked,
    normalSkillUltimateEnergy: { ...snapshot.normalSkillUltimateEnergy },
    squad: [...squad],
    operators,
    baseUltimateRecoveryRestrictions,
    ultimateRecoveryRestrictionHandles: new Map(),
    nextUltimateRecoveryRestrictionHandle: 1,
    sharedSpGainModifiers: { modifiers: [] },
    sharedSpRecoveryModifiers: { modifiers: [] },
  };
}
