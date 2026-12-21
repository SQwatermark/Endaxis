import { compileSetting } from './infliction.mjs';
import { Unsupported, requireRule } from './errors.mjs';
import { literal, expr, pascal, elemental } from './operands.mjs';
import { tag } from './schema.mjs';
import {
  FORCED_SPELL_STATUS_BUFFS,
  ELEMENTAL_ATTACHMENT_TAGS,
  NATIVE_ELEMENT_VALUES,
  DAMAGE_RESISTANCE_ATTRIBUTES,
  nativeSkillInterruptPriority,
  timeDilationRuntimeConfig,
  curves,
  deriveAnonymousDamageStepKey,
  resolveStaticPlayerDamageSnapshots,
  damageScaleReceiptDetail,
  freezeAttackReceiptDetail,
  DamageScaleAccumulator,
  classifyDamageTags,
  injectDamageScaleAttributes,
  PHYSICAL_NO_GUARD_BUFF,
  PHYSICAL_INFLICTION_BUFFS,
  reactionDamageKind,
  isIgniteDamage,
} from '../compiled/reference.mjs';

function target(b, t) {
  if (!t) return { kind: 'Owner' };
  switch (t.kind) {
    case 'abilitySystemSource':
      return { kind: 'ImmediateSource', of: [target(b, t.owner)] };
    case 'owner':
    case 'source':
      return { kind: pascal(t.kind) };
    case 'battleMainTarget':
    case 'mainTarget':
      return { kind: 'Enemy' };
    case 'limit':
      return { kind: 'Limit', base: [target(b, t.targets)], max: t.count };
    case 'factionHitBox':
      requireRule(t.factionTarget === 'anti' && t.checkAlive, 'hitbox');
      return { kind: 'Enemy' };
    case 'inputTarget':
      return { kind: 'Input' };
    case 'mainCharacter':
      return { kind: 'Controlled' };
    case 'tagFilter':
      return {
        kind: 'Filtered',
        base: [target(b, t.targets)],
        mode: { kind: pascal(t.tagQueryType) },
        tags: t.tags.map(k => b.key(k)),
      };
    case 'enemyByTags':
      return {
        kind: 'EnemyTagged',
        mode: { kind: pascal(t.tagQueryType) },
        tags: t.tags.map(k => b.key(k)),
      };
    case 'exclude':
      return {
        kind: 'Except',
        include: [target(b, t.targets)],
        exclude: [target(b, t.excludeTargets)],
      };
    case 'ownerSpawned':
      requireRule(
        t.objectType === 'abilityEntity' &&
          ['owner', 'source'].includes(t.owner.kind) &&
          !t.tagQuery &&
          !t.tags,
        'owned filter',
      );
      return {
        kind: 'Owned',
        same: !!t.sameSourceSkillCast,
        source: t.owner.kind === 'source',
        filters: (t.tagFilters ?? []).map(f => ({
          mode: { kind: pascal(f.queryType) },
          tags: f.tags.map(k => b.key(k)),
        })),
      };
    case 'fixed':
      if (t.target === 'caster') return { kind: 'Source' };
      if (t.target === 'enemy') return { kind: 'Enemy' };
      break;
    case 'context':
      return { kind: 'Group', key: b.key(t.key) };
    case 'characterTeam':
      return { kind: 'Team', exclude_owner: !!t.excludeOwner, source: t.owner?.kind === 'source' };
  }
  throw new Unsupported('target ' + t.kind);
}
function predicate(b, node, scope, visit, consumer) {
  const c = expr(node);
  const into = t => target(b, t);
  const op = () => ({ kind: pascal(c.operator) });
  const mode = () => ({ kind: pascal(c.tagQueryType ?? c.match ?? 'hasAny') });
  const tags = () => {
    requireRule(c.tags ?? c.buffTags, 'tag parameters ' + c.kind);
    return (c.tags ?? c.buffTags).map(t => b.key(t));
  };
  switch (c.kind) {
    case 'operatorRoleIn':
    case 'operatorWeaponTypeIn':
      return {
        kind: 'Role',
        target: into(c.target),
        weapon: c.kind === 'operatorWeaponTypeIn',
        items: (c.roles ?? c.weaponTypes).map(k => b.key(k)),
      };
    case 'deckAttributeCompare': {
      const side = v =>
        typeof v === 'string'
          ? { kind: 'Attribute', id: b.key(v) }
          : { kind: 'Operand', value: b.value(v) };
      return {
        kind: 'Attribute',
        target: into(c.target),
        op: op(),
        left: side(c.left),
        right: side(c.right),
      };
    }
    case 'skillHasHit':
      return { kind: 'Hit' };
    case 'poiseCompare':
      return {
        kind: 'Poise',
        target: into(c.target),
        missing: !!c.returnValueIfMissing,
        op: op(),
        value: b.value(c.value),
      };
    case 'targetStaggered':
      return { kind: 'Staggered', target: into({ kind: 'fixed', target: c.target }) };
    case 'enemySuperArmorCompare':
      return { kind: 'Armor', target: into(c.target), op: op(), value: b.value(c.value) };
    case 'enemyRankIn':
      return { kind: 'Rank', target: into(c.target), ranks: c.ranks.map(k => b.key(k)) };
    case 'targetDistance':
      // 固定木桩的技能范围检查与正式 TargetContext 相同，双方近似重合。
      return {
        kind: 'Range',
        source: into(c.source),
        target: into(c.target),
        within: c.lessThan ? 0 <= Math.fround(c.distance) : 0 > Math.fround(c.distance),
      };
    case 'globalCooldownPresent':
    case 'timedMarkerPresent':
      requireRule(typeof c.markerId === 'string', 'dynamic marker');
      return {
        kind: 'Marker',
        cooldown: c.kind === 'globalCooldownPresent',
        target: into(c.target),
        key: b.key(c.markerId),
        absent: !!c.returnTrueIfNotExists,
      };
    case 'targetObjectTypeMatch':
      requireRule(
        c.objectTypes.every(t =>
          ['enemy', 'enemyPart', 'operator', 'character', 'abilityEntity'].includes(t),
        ),
        'object kind',
      );
      return {
        kind: 'ObjectKind',
        target: into(c.target),
        actor: c.objectTypes.some(t => ['operator', 'character'].includes(t)),
        entity: c.objectTypes.includes('abilityEntity'),
        enemy: c.objectTypes.includes('enemy'),
      };
    case 'targetsEqual':
      return { kind: 'Same', first: into(c.first), second: into(c.second) };
    case 'eventSkillIdIn':
      return { kind: 'SkillId', ids: c.skillIds.map(k => b.key(k)) };
    case 'eventSkillCastMatchesBuffSource':
      return { kind: 'SameCast' };
    case 'currentBuffStackCompare':
      return { kind: 'Layers', op: op(), value: b.value(c.value) };
    case 'constant':
      return { kind: 'Constant', value: c.value };
    case 'healthCompare':
      requireRule(['ratio', 'current'].includes(c.valueType), 'health value');
      return {
        kind: 'Health',
        target: into(c.target),
        ratio: c.valueType === 'ratio',
        op: op(),
        value: b.value(c.value),
      };
    case 'eventSpGainMatch':
      return {
        kind: 'SpGain',
        sources: (c.sources ?? []).map(k => b.key(k)),
        methods: (c.gainKinds ?? []).map(k => b.key(k)),
      };
    case 'eventDamageTypeIn':
      return { kind: 'Element', elements: c.damageTypes.map(t => b.key(t)) };
    case 'checkMainCharacter':
      return { kind: 'Main', target: into(c.target) };
    case 'entityCountCompare':
      return { kind: 'Count', target: into(c.target), op: op(), value: c.value };
    case 'entityTagMatch':
      return { kind: 'Tagged', target: into(c.target), tags: tags(), mode: mode() };
    case 'checkActionResult':
      return {
        kind: 'Action',
        entry: visit(c.action.$sequence, 0, JSON.stringify([consumer, 'condition', node.nodeId])),
      };
    case 'actionValueCompare':
      return { kind: 'Compare', left: b.value(c.left), op: op(), right: b.value(c.right) };
    case 'eventSkillTypeIn':
    case 'originSkillTypeIn':
      return {
        kind: 'SkillType',
        origin: c.kind === 'originSkillTypeIn',
        types: c.skillTypes.map(t => tag('Category', t)),
      };
    case 'eventInflictionElementIn':
      return { kind: 'Element', elements: c.elements.map(t => b.key(t)) };
    case 'eventPhysicalInflictionTypeIn':
      return { kind: 'PhysicalType', types: c.types.map(id => b.key(id)) };
    case 'eventConsumedBuffLayerCompare':
      return {
        kind: 'Consumed',
        op: op(),
        value: b.value(c.value),
        save: c.outputKey ? b.key(c.outputKey) : 0,
      };
    case 'eventBuffIdMatch':
      return { kind: 'EventBuff', ids: c.buffIds.map(id => b.key(id)) };
    case 'eventBuffTagsMatch':
      return { kind: 'EventTags', tags: tags(), mode: mode() };
    case 'eventDamageTagsMatch':
      return { kind: 'DamageTags', tags: tags(), mode: mode() };
    case 'buffTagIdCountCompare':
    case 'buffStackCompare':
    case 'buffIdStackCompare':
      return {
        kind: 'HasBuff',
        target: into(c.target),
        effects: (c.buffIds ?? []).map(k => b.key(k)),
        tags: c.buffTags ? tags() : [],
        mode: mode(),
        same: !!c.sameSourceSkillCast,
        distinct: c.kind === 'buffTagIdCountCompare',
        missing: !!c.compareZeroWhenTargetMissing,
        op: op(),
        value: b.value(c.value),
      };
    default:
      throw new Unsupported('condition ' + c.kind);
  }
}

// 只编译面板中的静态槽位和注入顺序。命中时再叠加生效实例，保留每一项来源。
function hit(b, scope, step, callSite, node) {
  const x = step.parameters,
    element = x.damageType,
    catalog = step.kind === 'dealAttackScaledDamage',
    canCritical = catalog ? x.canCritical : true,
    ignite = isIgniteDamage(x.tags ?? []);
  requireRule(
    ['actionSource', 'actionOwner'].includes(x.attacker ?? 'actionSource'),
    'damage owner',
  );
  const { operator, attrs } = b.meta.actors[scope.who];
  const { operatorId, panel } = operator;
  const enemy = b.enemy,
    def = enemy.defenderAttributes;
  const resist = def.resistances[element];
  requireRule(resist && def.defense >= 0, 'enemy resistance');
  const { attacker: a, defender: d } = resolveStaticPlayerDamageSnapshots(
    { operatorId, panel, enemy, ...(scope.root ? { program: scope.root } : {}) },
    step,
    attrs,
  );
  requireRule(
    a.attack === panel.attack &&
      panel.criticalRate === a.criticalRate &&
      a.criticalDamageIncrease === panel.criticalDamage,
    'dynamic attack panel',
  );
  const attributes = [],
    scaleSources = [],
    details = a.modifierDetails.filter(
      m => m.attribute === 'Atk' || m.attribute === 'criticalRate',
    );
  injectDamageScaleAttributes(
    new DamageScaleAccumulator(),
    {
      attacker: a,
      defender: d,
      damageType: element,
      classifications: classifyDamageTags(x.tags),
      defenderStaggered: true,
    },
    (side, zone, attr) => {
      const value = side === 'attacker' ? a[attr] : d[attr];
      const sources = ((side === 'attacker' ? a : d).modifierDetails ?? [])
        .filter(mod => mod.attribute === attr)
        .map(mod => ({ ...mod, zone }));
      attributes.push({
        attribute: b.key(attr),
        side: tag('Side', side),
        zone: tag('Zone', zone),
        value,
        broken: attr === 'damageToStaggeredEnemyIncrease',
        sources: sources.length ? scaleSources.push(sources) : 0,
      });
    },
  );
  const reaction = reactionDamageKind(x.tags ?? []);
  const instant = (x.instantAttributeModifiers ?? []).map(m => {
    requireRule(
      m.targetSide === 'attacker' &&
        ['criticalRate', 'criticalDamageIncrease'].includes(m.attribute) &&
        ['baseAddition', 'finalMultiplier'].includes(m.slot) &&
        m.attributeTiming === 'runtime',
      'instant attribute ' + m.attribute,
    );
    return {
      attribute: b.key(m.attribute),
      slot: { kind: pascal(m.slot) },
      value: b.value(m.value),
    };
  });
  requireRule(!x.instantDamageScaleModifiers?.length, 'instant damage scale');
  requireRule(
    !x.takeAttackSnapshot || (scope.phase === 'trigger' && scope.snapshots),
    'snapshot outside buff trigger',
  );
  const standard = x.calculation === undefined || x.calculation === 'standard';
  requireRule(standard || x.calculation === 'breakingAttack', 'calculation ' + x.calculation);
  const taken = standard ? 1 : def.breakingAttackDamageTakenMultiplier;
  const scale = expr(x.attackScale),
    k = b.hits.push({
      base: standard
        ? { kind: 'Standard' }
        : { kind: 'Breaking', taken, multiplier: x.calculationMultiplier ?? 1 },
      snapshot: !!x.takeAttackSnapshot,
      instant,
      resistance_key: b.key(DAMAGE_RESISTANCE_ATTRIBUTES[element].resistance),
      resistance_percent: resist.percent,
      taken: resist.damageTakenMultiplier,
      buff_damage: catalog,
      can_critical: canCritical,
      ignite,
      owner: x.attacker === 'actionOwner',
      element: b.key(element),
      tags: (x.tags ?? []).map(t => b.key(t)),
      attributes,
      defense: 1 / (1 + 0.01 * def.defense),
      shelter: def.shelterDamageMultiplier,
      physical: reaction === 'physicalInfliction',
      burst: reaction === 'spellBurst',
      finisher: !!x.tags?.includes('powerAttack'),
      before_poise: !!x.staggerBeforeDamage,
      controlled_poise: !!x.staggerOnlyWhenCasterControlled,
      scale: b.value(scale),
      poise: b.value(x.stagger ?? 0),
    });
  const key = catalog ? null : (step.key ?? deriveAnonymousDamageStepKey(callSite, node));
  const base = {
    ...freezeAttackReceiptDetail(a.attack, a.attackDetail),
    ...damageScaleReceiptDetail(),
    attack: a.attack,
    criticalRate: a.criticalRate,
    criticalDamageIncrease: a.criticalDamageIncrease,
    criticalExpectationMultiplier:
      1 + Math.max(0, Math.min(a.criticalRate, 1)) * a.criticalDamageIncrease,
    enemyDefense: def.defense,
    enemyResistancePercent: resist.percent,
    enemyBaseResistancePercent: resist.percent,
    damageTakenMultiplier: resist.damageTakenMultiplier,
    resistancePercentMultiplier: Math.max(0, 1 - resist.percent / 100),
    weaknessDamageMultiplier: 1,
    shelterDamageMultiplier: def.shelterDamageMultiplier,
    directDamageMultiplier: 1,
    sourceLevel: panel.level,
    damageType: element,
    canCritical,
    standardCalculation: standard,
    ...(taken === 1 ? {} : { finisherMultiplier: taken }),
    ...(catalog ? {} : { stepKey: key }),
  };
  if (x.takeAttackSnapshot) scope.snapshots.push(k);
  b.meta.hits.push({
    snapshot: !!x.takeAttackSnapshot,
    reaction,
    ignite,
    catalog,
    actor: scope.who,
    key,
    scale: scale.key,
    tags: x.tags,
    details,
    scaleSources,
    base,
    site: scope.skill,
    burst: scope.burst,
  });
  return k;
}

function grant(b, scope, g) {
  let key = g.buffId;
  if (typeof key !== 'string') key = scope.strings?.[expr(key)?.blackboardKey];
  requireRule(typeof key === 'string', 'dynamic buff');
  const effect = b.effect(key, scope, g.stringBlackboardAssignments);
  const assign = b.assignments(g.blackboardAssignments);
  for (const [dest, src] of Object.entries(g.copiedBlackboardAssignments ?? {}))
    assign.push({ key: b.key(dest), value: b.value({ kind: 'blackboard', key: src }) });
  return { effect: literal(effect), assign };
}
export function commands(b, n, visit, scope, meta, callSite, node) {
  const x = n.parameters,
    tgt = ref => target(b, ref);
  function test(operand) {
    meta.check = expr(operand).kind;
    return predicate(b, operand, scope, visit, node);
  }
  switch (n.kind) {
    case 'addEntityTags':
      requireRule(scope.skill || scope.phase === 'duringEnable', 'temporary tag lifetime');
      return {
        kind: 'AddTags',
        target: tgt(x.targets),
        paths: x.tags.map(k => ({ keys: b.gameplayTags([k]) })),
      };
    case 'listenForTagQuery':
      requireRule(scope.phase === 'duringEnable', 'tag listener outside enabled buff');
      return {
        kind: 'WatchTags',
        when: x.executeOnMatch,
        query: { mode: { kind: pascal(x.tagQueryType) }, tags: x.tags.map(k => b.key(k)) },
        body: visit(x.sequence.$sequence),
      };
    case 'switch':
      return {
        kind: 'Switch',
        key: b.value(x.choice),
        choices: n.options.map((opt, i) => ({
          value: b.value(opt.value),
          entry: visit(opt.sequence.$sequence, i),
        })),
        fallback: visit(n.default?.$sequence ?? n.otherwise?.$sequence),
        always: !!x.alwaysNext,
      };
    case 'invertNextResult':
      return { kind: 'Invert' };
    case 'readBuffStackCount':
    case 'readBuffBlackboard': {
      const q = x.query;
      requireRule(['id', 'tag'].includes(q.kind), 'buff query');
      const common = {
        target: tgt(x.target),
        key: b.key(x.outputKey),
        ids: (q.buffIds ?? []).map(id => b.key(id)),
        mode: { kind: pascal(q.tagQueryType ?? 'hasAny') },
        tags: (q.buffTags ?? []).map(t => b.key(t)),
      };
      return n.kind === 'readBuffStackCount'
        ? { kind: 'CountBuff', ...common }
        : { kind: 'ReadBuff', ...common, read: b.key(x.desiredKey) };
    }
    case 'igniteBuffs':
      return {
        kind: 'Ignite',
        target: tgt(x.target),
        source: tgt(x.source === 'currentBuffSource' ? { kind: 'source' } : x.source),
        signal: b.key(x.igniteType),
        key: x.successTargetContextKey ? b.key(x.successTargetContextKey) : 0,
      };
    case 'setGlobalCooldown':
    case 'createTimedMarker':
      requireRule(typeof x.markerId === 'string' && !x.autoFinishByAction, 'bound marker');
      return {
        kind: 'Mark',
        cooldown: n.kind === 'setGlobalCooldown',
        target: tgt(x.targets ?? x.target),
        key: b.key(x.markerId),
        duration: b.value(x.durationSeconds),
        global: n.kind === 'setGlobalCooldown' || x.timeDomain === 'globalScaled',
      };
    case 'skillAffix':
      return { kind: 'Affix' };
    case 'finishParentGlobalBuff':
      return { kind: 'FinishParent' };
    case 'createGlobalBuff': {
      const d = x.definition;
      requireRule(
        x.source === 'caster' &&
          !x.count &&
          !x.finishByAction &&
          !d.sharedSpModifiers?.length &&
          (d.stackingType === 'stack' || d.stackingType === 'unlimited'),
        'global buff mode',
      );
      return {
        kind: 'GrantGlobal',
        id: b.key(x.globalBuffId),
        cap: d.maxStackCount ?? 0,
        duration: b.value(d.durationSeconds ?? -1),
        board: b.assignments(d.blackboard),
        bind: b.assignments(x.blackboardAssignments),
        grants: d.children.map(g => grant(b, scope, g)),
      };
    }
    case 'applyPhysicalInfliction': {
      requireRule(
        (!x.returnWhen || x.returnWhen === 'always') && !x.isExtra,
        'infliction mode ' + x.type,
      );
      return {
        kind: 'Physical',
        multiplier: b.value(x.damageMultiplier ?? 1),
        multiplier_key: x.type === 'crush' ? b.key('dmg_multiplier') : 0,
        ignore_key: x.type === 'crush' && x.ignoreHitEffect ? b.key('ignore_hit_effect') : 0,
        target: tgt(x.target),
        source: tgt(x.source),
        type_id: b.key(x.type),
        knock_down: x.type === 'knockDown',
        no_guard: b.effect(PHYSICAL_NO_GUARD_BUFF, scope),
        reaction:
          x.targetFilter === 'skipAll' ? 0 : b.effect(PHYSICAL_INFLICTION_BUFFS[x.type], scope),
        skip: x.targetFilter === 'skipAll',
        force: !!x.force,
      };
    }
    case 'anyCondition':
      meta.checks = n.conditions.map(q => expr(q).kind);
      return {
        kind: 'Any',
        conditions: n.conditions.map((q, i) => predicate(b, q, scope, visit, node + '/' + i)),
      };
    case 'conditional':
      requireRule(
        n.whenTrue?.$sequence === null && !n.whenFalse && !x.alwaysNext,
        'non-empty nested condition',
      );
      return { kind: 'Test', condition: test(x.condition) };
    case 'checkCondition':
      return { kind: 'Test', condition: test(x.condition) };
    case 'ifElse':
      return {
        kind: 'Branch',
        condition: test(n.condition),
        yes: visit(n.whenTrue.$sequence),
        no: visit(n.whenFalse.$sequence, 1),
        always: !!x.alwaysNext,
      };
    case 'pull':
      return {
        kind: 'Pull',
        targets: tgt(x.targets),
        destination: tgt(x.destination),
        enemy: x.targetType === 'Enemy',
        always: !!x.alwaysNext,
      };
    case 'mergeContextTargets':
      return { kind: 'Merge', sources: x.sources.map(tgt), key: b.key(x.saveToContextKey) };
    case 'createSpatialPointTargets':
      return {
        kind: 'Points',
        key: b.key(x.saveToContextKey),
        origin: tgt(x.origin),
        count: b.value(x.count),
      };
    case 'findCharacterTeamTargets':
      requireRule(
        ['controlledOperator', 'allOperators'].includes(x.selection.kind),
        'team health selection',
      );
      return {
        kind: 'Find',
        target: { kind: x.selection.kind === 'controlledOperator' ? 'Controlled' : 'Party' },
        key: b.key(x.saveToContextKey),
      };
    case 'findTargets': {
      const query = x.query,
        key = b.key(x.saveToContextKey);
      if (query.kind === 'abilityEntityTarget') return { kind: 'EntityTarget', key };
      return { kind: 'Find', target: tgt(query), key };
    }
    case 'copyContextTargets':
      return {
        kind: 'Copy',
        target: x.excludeTargets
          ? { kind: 'Except', include: [tgt(x.source)], exclude: [tgt(x.excludeTargets)] }
          : tgt(x.source),
        key: b.key(x.saveToContextKey),
      };
    case 'once':
      return {
        kind: 'Once',
        body: visit(n.body.$sequence),
        key: x.delayedTriggerInputKey ? b.key(x.delayedTriggerInputKey) : 0,
      };
    case 'repeatEachTick': {
      const channel = x.nativeChanneling;
      requireRule(channel, 'repeat mode');
      return {
        kind: 'Channel',
        target: tgt(channel.target),
        body: visit(n.body.$sequence),
        each: channel.executeEachFrame,
        gap: channel.triggerIntervalSeconds,
        max: channel.maxCountPerTarget,
        per_target: channel.targetTriggerIntervalSeconds,
        catch_up: channel.catchUpMissedTicks,
      };
    }
    case 'forEachContextTarget':
      return { kind: 'Each', target: tgt(x.targets), body: visit(n.body.$sequence) };
    case 'hideUi':
      requireRule(!x.onlyBlockInput, 'input-only restriction');
      return { kind: 'Presentation' };
    case 'aura':
      if (
        x.maxInfluenceCountPerTarget === 1 &&
        !n.onExit?.$sequence &&
        !x.buffs.length &&
        n.onEnter?.$sequence
      )
        return { kind: 'Aura', target: tgt(x.targets), on_enter: visit(n.onEnter.$sequence) };
    case 'applyBuff': {
      if (n.kind === 'aura')
        requireRule(
          !n.onEnter?.$sequence &&
            !n.onExit?.$sequence &&
            (x.targets.kind === 'characterTeam' ||
              (x.targets.kind === 'enemyByTags' && !x.targets.tags.length)),
          'non-static aura',
        );
      requireRule(
        !x.iconDurationSource || x.iconDurationSource.kind === 'actionOwnerAbilityEntity',
        'icon source',
      );
      const grants = x.buffs.map(g => grant(b, scope, g));
      return {
        kind: 'Apply',
        aura: n.kind === 'aura',
        successors: (x.inheritToNextSkillIds ?? []).map(key => b.key(key)),
        count: b.value(x.count ?? 1),
        lifetime_cast: x.lifetimeOwner === 'currentCastSkill',
        target: tgt(x.targets),
        source: tgt(x.source ?? { kind: 'source' }),
        grants,
        linked: n.kind === 'aura' || !!x.finishByAction,
        child: !!x.asChildBuff,
        inherit: !!x.inheritSourceSkillCastInfo,
        icon: !!x.iconDurationSource,
      };
    }
    case 'setCharacterPassiveUiValue':
      return { kind: 'PassiveUi', target: tgt(x.target), value: b.value(x.value) };
    case 'finishBuffsByTag':
    case 'finishBuffsById':
      requireRule(['other', 'early'].includes(x.reason), 'finish reason');
      return {
        kind: 'Remove',
        count: b.value(x.count ?? 0),
        limited: x.count !== undefined,
        target: tgt(x.targets),
        source: tgt(x.finishSource),
        specific: !!x.buffSource,
        filter: tgt(x.buffSource),
        reason: tag('Reason', x.reason),
        ids: (x.buffIds ?? []).map(k => b.key(k)),
        tags: (x.buffTags ?? []).map(k => b.key(k)),
        mode: { kind: pascal(x.tagQueryType ?? 'hasAny') },
      };
    case 'adjustSkillCooldown': {
      const by_type = x.skill.kind === 'type';
      const skill = by_type
        ? {
            basicAttack: 'attack',
            battleSkill: 'normalSkill',
            comboSkill: 'comboSkill',
            ultimate: 'ultimateSkill',
            finisher: 'breakingAttack',
            dodge: 'dodge',
          }[x.skill.skillType]
        : x.skill.skillId;
      requireRule(
        skill &&
          ['reduce', 'set'].includes(x.operation) &&
          ['absoluteSeconds', 'baseDurationRatio'].includes(x.basis),
        'cooldown adjustment',
      );
      return {
        kind: 'AdjustCooldown',
        target: x.target === 'caster' ? { kind: 'Source' } : tgt(x.target),
        skill: b.key(skill),
        by_type,
        value: b.value(x.value),
        reduce: x.operation === 'reduce',
        ratio: x.basis === 'baseDurationRatio',
      };
    }
    case 'changeNativeSkillType':
      return {
        kind: 'SkillType',
        skill: b.key(x.targetSkillKey),
        category: nativeSkillInterruptPriority(x.nativeSkillType),
      };
    case 'setIgnoreGlobalTimeScale':
      requireRule(x.targets && (!x.revertOnEnd || scope.skill), 'unbound time override');
      return {
        kind: 'IgnoreGlobal',
        target: tgt(x.targets),
        ignore: !!x.ignore,
        revert: !!x.revertOnEnd,
      };
    case 'interruptCurrentSkill':
      return { kind: 'Interrupt', target: tgt(x.targets) };
    case 'markCurrentSkillCanInterrupt':
      return { kind: 'Interruptible' };
    case 'findOwnerSpawnedAbilityEntities': {
      requireRule(!x.circularOrder, 'circular ordering');
      let target =
        x.objectType === 'none'
          ? { kind: 'Empty' }
          : tgt({ ...x, kind: 'ownerSpawned', objectType: x.objectType ?? 'abilityEntity' });
      if (x.maxTargets !== undefined) target = { kind: 'Limit', base: [target], max: x.maxTargets };
      return { kind: 'Find', key: b.key(x.saveToContextKey), target };
    }
    case 'finishOwner':
      return { kind: 'FinishOwner', target: tgt(x.targets) };
    case 'storeEventSpGainAmount':
      return {
        kind: 'ReadSp',
        requested: x.outputKey ? b.key(x.outputKey) : 0,
        actual: x.realDeltaOutputKey ? b.key(x.realDeltaOutputKey) : 0,
      };
    case 'saveTargetDistance':
      return {
        kind: 'Distance',
        source: tgt(x.source),
        target: tgt(x.target),
        key: b.key(x.outputKey),
      };
    case 'storeAttributeValue':
    case 'storeSourceAttributeValue': {
      requireRule(
        x.attribute.kind === 'specific' &&
          ['armedNonConverted', 'finalNonConverted'].includes(x.stage),
        'attribute lookup',
      );
      const key =
        x.attribute.key === 'maxHealth'
          ? 'MaxHp'
          : x.attribute.key === 'level'
            ? 'Level'
            : x.attribute.key;
      b.attributes.add(key);
      return {
        kind: 'Attribute',
        catalog: n.kind === 'storeAttributeValue',
        attr: b.key(key),
        target: tgt(typeof x.target === 'string' ? { kind: x.target } : x.target),
        key: b.key(x.targetKey),
        base: b.value(x.base),
        divisor: b.value(x.divisor),
        multiplier: b.value(x.multiplier),
        floor: !!x.useFloor,
        armed: x.stage === 'armedNonConverted',
      };
    }
    case 'calculateActionValue':
    case 'modifyActionValue': {
      const calculate = n.kind === 'calculateActionValue';
      meta.operation = x.operation;
      meta.leftKey = calculate ? expr(x.left)?.key : x.key;
      meta.rightKey = expr(calculate ? x.right : x.value)?.key;
      const left = calculate ? b.value(x.left) : b.value({ kind: 'blackboard', key: x.key });
      requireRule(
        ['assign', 'multiply', 'add', 'subtract', 'divide'].includes(x.operation),
        'math ' + x.operation,
      );
      return {
        kind: 'Write',
        key: b.key(x.key),
        op: { kind: pascal(x.operation) },
        left,
        right: b.value(calculate ? x.right : x.value),
        calculate,
      };
    }
    case 'launchProjectile': {
      requireRule(scope.root, 'non-skill missile');
      requireRule(
        x.faction === 'good' &&
          (!x.source || x.source === 'actionSource') &&
          !x.syncTimeScale &&
          !x.onlyHitTargets,
        'projectile source, clock or target filter',
      );
      requireRule(
        !x.hit || (!x.hit.hitTagFilter && (!x.hit.target || x.hit.target === 'currentTarget')),
        'projectile hit filter',
      );
      requireRule(
        [x.emitters, x.targets].every(t => !t || t.kind === 'context'),
        'projectile launch groups',
      );
      const schedule = {
        endFrame: b.value(x.schedule.endFrame),
        callbacks: x.schedule.callbacks.map((t, i) => {
          requireRule(t.event === n.callbacks[i]?.event, 'projectile callback order');
          return {
            event: { kind: pascal(t.event) },
            hitKind: t.hitKind ? { kind: pascal(t.hitKind) } : undefined,
            triggerFrames: t.triggerFrames.map(v => b.value(v)),
          };
        }),
      };
      meta.projectile = x.projectileId;
      return {
        kind: 'Launch',
        schedule,
        children: n.callbacks.map(cb => b.skill(cb.skill, scope.who, scope.root)),
        targets: x.targets ? b.key(x.targets.contextKey) : 0,
        emitters: x.emitters ? b.key(x.emitters.contextKey) : 0,
        initial: b.assignments(x.entityInitialValues),
        assign: b.assignments(x.entityAssignments),
        current: x.hit?.target === 'currentTarget',
        recycle: x.recycleDelaySeconds ?? 0,
        inherit: !!x.inheritActionBlackboard,
      };
    }
    case 'setAbilityEntityRemainingDuration':
      return { kind: 'SetRemaining', target: tgt(x.target), value: b.value(x.value) };
    case 'spawnAbilityEntity': {
      const definition = b.summon(x.abilityEntityId, scope);
      const entity = b.meta.summons[definition].def;
      requireRule(
        !x.dieWhenSourceDies &&
          (x.source.kind === 'source' ||
            (x.source.kind === 'owner' &&
              scope.skill &&
              b.meta.skills[scope.skill].category !== 'auxiliary')) &&
          x.childSkillId,
        'summon source',
      );
      const child = entity.childSkills?.[x.childSkillId] ?? entity.childSkill;
      requireRule(child?.skillId === x.childSkillId, 'spawn child program');
      return {
        kind: 'Spawn',
        definition,
        duration:
          x.overrideDurationSeconds === undefined ? [] : [b.value(x.overrideDurationSeconds)],
        child: b.skill(child, scope.who, scope.root ?? child),
        point: x.bornAt.kind === 'fixedPoint',
        at: tgt(x.bornAt.kind === 'fixedPoint' ? x.bornAt.owner : x.bornAt),
        target: x.target ? tgt(x.target) : { kind: 'Empty' },
        key: x.saveToContextKey ? b.key(x.saveToContextKey) : 0,
        inherit: !!x.inheritActionBlackboard,
        assign: b.assignments(x.blackboardAssignments),
      };
    }
    case 'dealStagger':
      requireRule(x.attacker === 'actionSource', 'stagger attacker');
      return {
        kind: 'Stagger',
        target: tgt(x.target),
        value: b.value(x.value),
        controlled: !!x.staggerOnlyWhenCasterControlled,
      };
    case 'dealAttackScaledDamage':
      return {
        kind: 'Damage',
        hit: hit(
          b,
          scope,
          { ...n, parameters: { ...x, attacker: 'actionSource' } },
          callSite,
          node,
        ),
        target: { kind: 'Owner' },
      };
    case 'dealDamage':
      return { kind: 'Damage', hit: hit(b, scope, n, callSite, node), target: tgt(x.target) };
    case 'startUltimateTimeDilation':
    case 'startTimeDilation': {
      const ult = n.kind === 'startUltimateTimeDilation',
        entity = x.scope === 'entity',
        global = ult || x.scope === 'global';
      const hit =
        x.scope === 'hitStop' &&
        ['source', 'owner'].includes(x.attacker.kind) &&
        ['Both', 'OnlyTarget', 'OnlyAttacker'].includes(x.affectType);
      const spec = ult ? [] : x.curve.kind === 'inline' ? x.curve.keys : curves[x.curve.key];
      requireRule(
        (hit || entity || global) && spec && !x.ignoredAbilityEntityTargets?.length,
        'dilation ' + x.scope,
      );
      const slot = ult ? 'ultimate' : (x.slot ?? 'TimeDilation/Layer/Entity/HitStop');
      const scaled = !!timeDilationRuntimeConfig.entityLifetimeUsesGlobalScaleBySlot.get(slot);
      const keys = spec.map(k => ({
        time: k.time,
        value: k.value,
        incoming: k.weightedMode & 1 ? k.inWeight : 1 / 3,
        outgoing: k.weightedMode & 2 ? k.outWeight : 1 / 3,
        slope_in: Number.isFinite(k.inTangent) ? k.inTangent : 0,
        slope_out: Number.isFinite(k.outTangent) ? k.outTangent : 0,
        step_in: !Number.isFinite(k.inTangent),
        step_out: !Number.isFinite(k.outTangent),
      }));
      const curve = b.curves.push({
        global,
        scaled,
        slot: b.key(slot),
        seconds: b.value(ult ? Number.MAX_VALUE : x.durationSeconds),
        constant: b.value(ult ? x.targetScale : 1),
        influence: b.value(x.influenceSkillCooldownSeconds ?? -1),
        keys,
        priority: x.priority,
      });
      b.meta.curves.push({ key: x.curve?.key, global, priority: x.priority, slot });
      const targets = global
        ? [...(ult ? [{ kind: 'source' }] : []), ...x.ignoredTargets]
        : entity
          ? x.targets
          : [x.targets];
      return {
        kind: 'Clock',
        owner: x.attacker?.kind === 'owner',
        link: ult || !!x.finishByAction,
        curve,
        attacker: ['Both', 'OnlyAttacker'].includes(x.affectType),
        include_target: x.affectType !== 'OnlyAttacker',
        targets: targets.map(tgt),
      };
    }
    case 'forceSpellStatus': {
      requireRule(!x.isExtra, 'extra forced status');
      return {
        kind: 'ForceStatus',
        source: tgt(x.source ?? { kind: 'source' }),
        target: x.target === 'enemy' ? { kind: 'Enemy' } : tgt(x.target),
        tag: b.key(ELEMENTAL_ATTACHMENT_TAGS[x.consumedElement]),
        native: NATIVE_ELEMENT_VALUES[x.consumedElement],
        layers: b.value(x.consumedLayers),
        count: b.value(x.count),
        effect: b.effect(FORCED_SPELL_STATUS_BUFFS[x.element], scope),
      };
    }
    case 'applyElementalInfliction': {
      const attachment = elemental(x.element, 'elementalAttachment'),
        burst = elemental(x.element, 'elementalBurst');
      requireRule(attachment && burst, 'element');
      const inverse = !!x.inverseReaction;
      b.inflictions.set([scope.who, x.element, inverse].join('/'), {
        who: scope.who,
        element: x.element,
        inverse,
      });
      const target =
        x.target === 'buffOwner'
          ? { kind: 'Owner' }
          : typeof x.target === 'object'
            ? tgt(x.target)
            : { kind: 'Enemy' };
      return {
        kind: 'Inflict',
        who: scope.who,
        source: x.source ? [tgt(x.source)] : [],
        inverse,
        target,
        element: b.key(x.element),
        extra: !!x.isExtra,
        attachment: b.effect(attachment.id, scope),
        burst: b.effect(burst.id, scope),
      };
    }
    case 'triggerSpellBurst':
      return { kind: 'Burst', element: b.key(x.burstType) };
    case 'jumpTimeline':
      requireRule(scope.skill, 'no timeline host');
      return { kind: 'Jump', destination: x.destinationFrame, condition: test(n.condition) };
    case 'refreshCurrentBuffAttributeModifiers':
      return { kind: 'Refresh' };
    case 'readSkillSettingData': {
      return { kind: 'Setting', items: x.items.map(item => compileSetting(b, item)) };
    }
    case 'gainSquadUltimateEnergyFromSkillCost':
      return { kind: 'TeamEnergy', coefficient: x.coefficient };
    case 'gainFinisherSp':
      return {
        kind: 'FinisherSp',
        from: tgt(x.source),
        target: tgt(x.target),
        recovery: b.enemy.stagger.finisherSpRecovery,
        coef: b.value(x.factor),
        source: b.key('powerAttack'),
        method: b.key('gain'),
      };
    case 'changeResource':
      if (x.resource === 'ultimateEnergy' && x.source.kind === 'source')
        return {
          kind: 'EnergyGain',
          target: tgt(x.targets),
          value: b.value(x.amount),
          coef: b.value(x.coefficient),
        };
      requireRule(
        x.resource === 'sp' &&
          x.targets.kind === 'source' &&
          ['gain', 'refund'].includes(x.spGainKind),
        'resource',
      );
      return {
        kind: 'Sp',
        source: b.key(x.spGainSource ?? 'default'),
        method: b.key(x.spGainKind),
        refund: x.spGainKind === 'refund',
        value: b.value(x.amount),
        coef: b.value(x.coefficient),
      };
    case 'overrideBasicAttackMapping':
      requireRule(x.skillIds.length === 1, 'mapping');
      return { kind: 'Basic', skill: b.key(x.skillIds[0]) };
    case 'reachSkillOperableBoundary':
      return { kind: 'Operable', skills: x.skillIds.map(id => b.key(id)) };
    default:
      throw new Unsupported(n.kind);
  }
}
