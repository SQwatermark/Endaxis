import { resolveBuffModifierNumber } from '../buffs/buffModifierNumberSource';
import type { BuffAppliedEvent } from '../buffs/buffOperationExecutor';
import type { CombatBuff, CombatBuffContainerOptions } from '../buffs/combatBuffs';
import type { BuffFinishReason, CombatSkillCastInfo } from '../state/foundationState';
import {
  buffDamageSignature,
  createBuffReceiptProjection,
  projectBuffAttributes,
  projectBuffDamageEffect,
} from './buffReceiptProjection';
import type { BuffDamageEffect, CombatReceiptEntry } from './combatReceipt';

type Buff = CombatBuff<string>;

/** 在 TS 运行时读取动态操作数，随后与批量回执使用同一套数据投影。 */
function damageEffects(buff: Buff): BuffDamageEffect[] {
  return buff.damageModifiers.flatMap(
    ({ runtimeState: { definition, numberSource }, condition }) => {
      if (condition?.damageTypes?.length === 0) return [];
      return definition.processors.flatMap(processor => {
        const value =
          processor.kind === 'damageScale'
            ? resolveBuffModifierNumber(numberSource, processor.addition, 'damage', 0)
            : processor.kind === 'instantAttribute' && 'slot' in processor.values
              ? resolveBuffModifierNumber(numberSource, processor.values.value, 'damage')
              : 0;
        return projectBuffDamageEffect(condition, definition.enabledSide, processor, value);
      });
    },
  );
}

/** 空修正不写入切面，恢复后仅比较上次发布的展示值。 */
function updateDamageEffectSignature(buff: Buff, damage: BuffDamageEffect[]) {
  const signature = buffDamageSignature(damage);
  const state = buff.runtimeState;
  if (state.lastDamageEffectSignature === signature) return false;
  if (signature === undefined) delete state.lastDamageEffectSignature;
  else state.lastDamageEffectSignature = signature;
  return true;
}

export function createBuffReceipts(
  record: (entry: Omit<CombatReceiptEntry, 'sequence' | 'frame' | 'time'>) => void,
) {
  const projection = createBuffReceiptProjection(record);
  const hooks: CombatBuffContainerOptions<string> = {
    onBuffCreated(buff, producedBy) {
      projection.created(buff, buff.skillCastInfo?.originCastId, producedBy);
    },
    onBuffStackChanged(buff, previousLayers, sourceId, info, producedBy) {
      projection.stackChanged(
        buff,
        buff.enhanceCount,
        previousLayers,
        sourceId,
        info?.originCastId,
        producedBy,
      );
    },
    onBuffEnabledChanged(buff) {
      projection.enabledChanged(buff, buff.isEnabled);
    },
    onBuffAttributeModifiersRefreshed(buff, previous) {
      const damage = damageEffects(buff);
      projection.modifiersRefreshed(
        buff,
        projectBuffAttributes(previous),
        projectBuffAttributes(buff.attributeModifiers),
        damage,
        updateDamageEffectSignature(buff, damage),
      );
    },
  };

  function applied(event: BuffAppliedEvent, buff: Buff) {
    const damage = damageEffects(buff);
    updateDamageEffectSignature(buff, damage);
    const { presentation, childPresentations } = buff.definition;
    const displaysLevel =
      presentation?.iconStyleInSquad === 'SpellAbnormal' ||
      childPresentations?.some(child => child.presentation.iconStyleInSquad === 'SpellAbnormal');
    projection.applied(
      buff,
      {
        sourceId: event.sourceId,
        castId: event.skillCastInfo?.originCastId,
        producedBy: event.producedBy,
        physicalInflictionType: event.physicalInflictionType,
        iconDurationSourceTargetId: event.iconDurationSourceTargetId,
        layers: buff.enhanceCount,
        enabled: buff.isEnabled,
        hasFiniteLifetime: buff.remainingDuration !== null,
        displayCount: displaysLevel ? buff.blackboard.getNumber('count') : undefined,
      },
      projectBuffAttributes(buff.attributeModifiers),
      damage,
    );
  }

  function removed(
    buff: Buff,
    reason: BuffFinishReason,
    event: 'BuffFinished' | 'BuffReleased' = 'BuffFinished',
  ) {
    projection.removed(buff, buff.enhanceCount, reason, event);
  }

  function enhanceAttempted(
    buff: Buff,
    attemptedLayers: number,
    info?: CombatSkillCastInfo | null,
  ) {
    projection.enhanceAttempted(buff, buff.enhanceCount, attemptedLayers, info?.originCastId);
  }

  return { hooks, applied, removed, enhanceAttempted };
}
