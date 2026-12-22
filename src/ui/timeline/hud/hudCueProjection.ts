import type { CombatReceiptEntry } from '@/core/combat/receipt/combatReceipt';
import { projectResourceChangePoints } from '@/core/projection/resourceChangePoints';

/** 分开保留成功支付和资源不足回执，避免从资源曲线净变化推断技能费用。 */
export function projectHudSpCosts(entries: readonly CombatReceiptEntry[]): Map<string, number> {
  const changes = new Map(
    projectResourceChangePoints(entries).map(point => [point.sequence, point]),
  );
  const paid = new Map<string, number>();
  const unpaid = new Map<string, number>();
  entries.forEach((entry, index) => {
    const castId = entry.data?.castId;
    if (typeof castId !== 'string') return;
    if (entry.event === 'SkillCostUnavailableAtStart' || entry.event === 'SkillCostRejected') {
      const value = entry.data?.spNeed;
      if (typeof value === 'number' && Number.isFinite(value) && value >= 0)
        unpaid.set(castId, value);
    }
    if (entry.event !== 'SkillCostApplied') return;
    let amount = paid.get(castId) ?? 0;
    for (let previousIndex = index - 1; previousIndex >= 0; previousIndex--) {
      const previous = entries[previousIndex]!;
      // 预览中会省略无关回执，不能跨过原记录中的间隔合并两笔费用。
      if (previous.sequence + 1 !== entries[previousIndex + 1]!.sequence) break;
      const change = changes.get(previous.sequence);
      if (
        !change ||
        previous.frame !== entry.frame ||
        previous.sourceId !== entry.sourceId ||
        previous.data?.castId !== castId ||
        previous.data?.skillId !== entry.data?.skillId
      )
        break;
      if (change.resource === 'sp') amount += Math.max(0, -change.requestedValue);
    }
    paid.set(castId, amount);
  });
  return new Map([...unpaid, ...paid]);
}
