import type { CombatReceiptEntry } from '../../../core/combat/receipt/combatReceipt';
import type { CombatReceiptView } from '../../../core/combat/receipt/combatReceiptHistory';

const groupsByHistory = new WeakMap<CombatReceiptView, ReturnType<typeof groupReceipts>>();

/** 技能诊断、敌人曲线和时间轴从同一份不可变历史取数，随历史一起释放。 */
export function timelineReceiptGroups(history: CombatReceiptView | undefined) {
  if (!history) return groupReceipts([]);
  let groups = groupsByHistory.get(history);
  if (!groups) {
    groups = groupReceipts(history.toArray());
    groupsByHistory.set(history, groups);
  }
  return groups;
}

/**
 * 按回执原序分组。同一事实可以参与多项投影，例如伤害同时改变血量并产生命中标记。
 * 这里只保存引用。日志、命中详情和来源追溯仍按原始序号访问完整历史。
 */
function groupReceipts(entries: readonly CombatReceiptEntry[]) {
  const actions: CombatReceiptEntry[] = [];
  const timeDilation: CombatReceiptEntry[] = [];
  const effects: CombatReceiptEntry[] = [];
  const operatorStates: CombatReceiptEntry[] = [];
  const inflictions: CombatReceiptEntry[] = [];
  const vitals: CombatReceiptEntry[] = [];
  for (const entry of entries) {
    const { event } = entry;
    switch (event) {
      case 'DamageApplied':
        effects.push(entry);
        vitals.push(entry);
        break;
      case 'HealingApplied':
      case 'MaxHealthChanged':
      case 'EnemyHealthCleared':
      case 'EnemyLifecycleChanged':
      case 'MaxPoiseChanged':
      case 'PoiseApplied':
      case 'PoiseRecovered':
      case 'PoiseBrokenTagEnded':
        vitals.push(entry);
        break;
      case 'ElementalInflictionApplied':
        effects.push(entry);
        inflictions.push(entry);
        break;
      case 'ElementalAttachmentConverted':
      case 'TimedMarkerFinished':
        effects.push(entry);
        break;
      case 'BuffApplied':
      case 'BuffStackChanged':
      case 'BuffFinished':
      case 'BuffReleased':
      case 'AbilityEntityFinished':
        effects.push(entry);
        operatorStates.push(entry);
        break;
      case 'CharacterPassiveUiValueChanged':
        operatorStates.push(entry);
        break;
      case 'AbilityEntitySpawned':
        operatorStates.push(entry);
        actions.push(entry);
        break;
      case 'TimeDilationStarted':
      case 'TimeDilationEnded':
      case 'TimeDilationRejected':
        timeDilation.push(entry);
        break;
      case 'CombatStepReached':
      case 'CombatConditionEvaluated':
      case 'TimelineActionStarted':
      case 'TimelineActionEnded':
      case 'SpChanged':
      case 'UltimateEnergyChanged':
        break;
      default:
        if (event.startsWith('Buff')) effects.push(entry);
        else actions.push(entry);
    }
  }
  return { actions, timeDilation, effects, operatorStates, inflictions, vitals };
}
