import { deriveHitId } from '../compiled/reference.mjs';
import { enums } from './schema.mjs';

function sameScale(a, b) {
  return Math.abs(a - b) <= 1e-5 * Math.max(1, Math.abs(b));
}
function baseCalculation(calculation, scale) {
  if (!calculation) return;
  const pending = [calculation];
  while (pending.length) {
    const entry = pending.pop();
    if (entry.sourceKind === 'skillSetting' && sameScale(entry.left, scale))
      return {
        operation: 'multiply',
        left: scale,
        right: 1,
        result: scale,
        sourceKind: 'skillSetting',
        sourceColumn: entry.sourceColumn,
      };
    if (entry.rightCalculation) pending.push(entry.rightCalculation);
    if (entry.leftCalculation) pending.push(entry.leftCalculation);
  }
}

export function damageReceipt(view, r, mods, panel, calculation) {
  const { meta, host, root, producer, buffs, collector } = view;
  const [
    who,
    cast,
    p,
    hit,
    n,
    separate,
    scale,
    extra,
    multiplier,
    baseDamage,
    damageScaleMultiplier,
    finalAttackValue,
    critical,
    criticalMultiplier,
    nonCriticalDamage,
    criticalDamage,
    expectedDamage,
    value,
    actualDamage,
    remainingHealth,
    defenseMultiplier,
    resistanceMultiplier,
    level,
    burst,
    arts,
  ] = r;
  const site = meta.hits[hit],
    originId = meta.origins[r[39]]?.action;
  const buff = p > 0 ? buffs.get(p) : undefined;
  const castId = meta.casts[cast]?.id ?? buff?.sourceActionId,
    stepKey = site.key;
  const sourceId = host(who),
    targetId = meta.enemy,
    producedBy = producer(p, cast, who, cast ? undefined : originId);
  const hitIdentity = collector.nextHitIdentity(producedBy, sourceId, targetId);
  const same = site.base.standardCalculation && sameScale(n, scale);
  const calc =
    same && calculation && sameScale(calculation.result, scale)
      ? calculation
      : separate
        ? baseCalculation(calculation, scale)
        : undefined;
  const data = {
    ...site.base,
    ...panel,
    value,
    damageBeforeAbsorption: value,
    actualDamage,
    remainingHealth,
    isCritical: !!critical,
    criticalMultiplier,
    defenseMultiplier,
    resistanceMultiplier,
    ...(site.snapshot ? { usesAttackSnapshot: true, currentAttack: r[45] } : {}),
    criticalRate: r[40],
    criticalDamageIncrease: r[41],
    criticalExpectationMultiplier: r[42],
    enemyResistancePercent: r[43],
    resistancePercentMultiplier: Math.max(0, 1 - r[43] / 100),
    shelterDamageMultiplier: r[44],
    weaknessShelterMultiplier: 1,
    runtimeExtensionMultiplier: 1,
    igniteMultiplier: site.ignite ? level : 1,
    physicalInflictionMultiplier: site.reaction === 'physicalInfliction' ? level : 1,
    ...(buff
      ? {
          buffId: buff.definition.id,
          buffOwnerId: buff.owner.ownerId,
          buffInstanceId: buff.instanceId,
        }
      : {}),
    ...(cast ? { skillType: root(cast).category } : {}),
    ...(!cast && !buff && originId ? { sourceActionId: originId } : {}),
    baseDamage: separate
      ? (panel ?? site.base).attack * scale
      : baseDamage / (site.base.finisherMultiplier || 1),
    hitIdentity,
    hitCriticalOverride: null,
    finalAttackValue,
    ...(site.base.standardCalculation ? { skillMultiplierPercent: scale * 100 } : {}),
    ...(site.scale && same ? { skillMultiplierSourceKey: site.scale } : {}),
    calculationMultiplier: 1,
    damageScaleMultiplier,
    nonCriticalDamage,
    criticalDamage,
    expectedDamage,
    ...(site.catalog
      ? { sourceActionId: buff.sourceActionId, ...(cast ? { castId } : {}) }
      : castId
        ? { castId, hitId: deriveHitId(castId, stepKey) }
        : {}),
  };
  if (site.tags?.includes('canBreakWeakness'))
    Object.assign(data, { canBreakWeakness: true, breaksWeakness: false });
  if (site.ignite) data.levelCoefficient = level;
  if (site.reaction)
    Object.assign(data, {
      ...(separate
        ? {
            artsIntensityMultiplier: multiplier,
            ...(arts < 0 ? {} : { artsIntensity: arts }),
            additionalScaleMultiplier: extra,
          }
        : {}),
      reactionDamageKind: site.reaction,
      levelCoefficient: level,
      ...(burst ? { spellBurstType: meta.strings[burst] } : {}),
    });
  for (let i = 0; i < enums.Zone.length; i++) {
    const zone = enums.Zone[i],
      offense = r[25 + i],
      defense = r[25 + enums.Zone.length + i];
    if (offense === 1 && defense === 1) continue;
    data['damageScale:' + zone] = Math.max(0, offense * defense);
    data['damageScale:' + zone + ':attacker'] = offense;
    data['damageScale:' + zone + ':defender'] = defense;
  }
  const stats = ['Atk', ...meta.statOrder];
  const attack = [
    ...site.details.filter(m => stats.includes(m.attribute)),
    ...mods
      .filter(m => !m.zone && stats.includes(m.attribute))
      .sort(
        (a, b) =>
          stats.indexOf(a.attribute) - stats.indexOf(b.attribute) ||
          (a.buff?.instanceId ?? 0) - (b.buff?.instanceId ?? 0),
      ),
  ];
  const adjustments = mods.filter(m => m.kind === 'damageScale');
  const contributions = [
    ...(site.snapshot ? [...attack, ...adjustments] : [...adjustments, ...attack]),
    ...site.details.filter(m => !stats.includes(m.attribute)),
    ...mods.filter(m => m.kind === 'attribute' && !m.zone && !stats.includes(m.attribute)),
    ...mods.filter(m => m.kind === 'attribute' && m.zone),
  ];
  return {
    event: 'DamageApplied',
    producedBy,
    ...(site.tags?.length ? { damageTags: site.tags } : {}),
    ...(contributions.length ? { appliedDamageModifiers: contributions } : {}),
    sourceId,
    targetId,
    ...(calc ? { skillMultiplierCalculation: calc } : {}),
    data,
  };
}
