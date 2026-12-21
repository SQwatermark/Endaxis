import { NativePorts } from './ports.mjs';
import { hasActionGraph } from './actions.mjs';
import { moduleAt, snake } from './symbols.mjs';

const root = 'src/core/combat/damage/';
const sourceOf = name => (name.startsWith('src/') ? name : root + name) + '.ts';
const functions = {
  'src/core/combat/receipt/combatObjectIdentity': {
    operationProducer: 'context action',
    combatObjectKey: 'ref',
  },
  'src/core/derivedObjectIdentity': { rootIdentity: 'root' },
  playerActiveDamage: {
    calculatePlayerActiveDamage: 'input criticalOverride',
  },
  breakingAttackDamage: { calculateBreakingAttackValue: 'input' },
  reactionDamageCritical: { reactionDamageKind: 'tags' },
  healthDamage: {
    spellBurstTypeFromDamageTags: 'tags',
  },
};

const methods = {
  StandardPlayerDamageEnvironment: [
    'src/core/combat/runtime/standardPlayerDamageEnvironment',
    {
      '#damageTargetPorts': 'attacker targetId step',
      '#damageDependencies': 'operatorId source={}',
    },
  ],
  HitIdentityIndex: [
    'src/core/combat/receipt/hitIdentity',
    {
      observeCreation: 'entry',
      nextHit: 'producer ownerId targetId',
    },
  ],
  PlayerDamageOperationExecutor: [
    'playerDamageOperationExecutor',
    {
      prepare: 'step operationContext data',
      execute: 'step operationContext data',
    },
  ],
};

const records = {
  panelModifier: 'kind panelSource sourceId side attribute slot value',
  skillModifier: 'kind sourceId sourceActionId side attribute slot value',
  directModifier:
    'kind sourceId sourceActionId buffId buff side attribute slot value zone addition',
  buffModifier:
    'buff buffId sourceId sourceActionId side kind multiplier zone addition attribute slot value consumedStacks',
  buffIdentity: 'ownerId instanceId',
  modifierCondition: 'side sourceId targetId skillCastId damageType tags gameplayTags',
  poiseCondition: 'side attackerId defenderId tags',
  sources: 'targetId environment attacker receiver defenderBuffs targetVitals',
  preparation: 'sourceId partTransferInfo tags gameplayTags skillCastInfo',
  drain:
    'sourceActionId baseDamage finalAttackValue nonCriticalDamage criticalDamage expectedDamage canCritical',
  prepared:
    'attackModifiers attack attackDetail attackScale attackScaleSourceKey skillSettingFactor attackScaleCalculation baseValue',
  runtimeBase: 'raw armed value minimum maximum modifiers',
  attackDetail:
    'operatorBaseAttack weaponBaseAttack attackPercent flatAttack panelAttack mainAttribute secondaryAttribute attributes coefficients runtimeBase',
  beforeDamage: 'sourceId partTransferInfo damageType tags gameplayTags',
  sample: 'expectedSequenceId castId',
  partPayload:
    'sourceId targetId damageType tags gameplayTags result skillCastInfo executingSkillId',
  globalRef: 'kind instanceId',
  buffRef: 'kind ownerId instanceId',
  actionRef: 'kind ownerId actionId',
  formula:
    'value isCritical criticalMultiplier defenseMultiplier resistanceMultiplier weaknessShelterMultiplier runtimeExtensionMultiplier igniteMultiplier physicalInflictionMultiplier',
  payload:
    'skillCastInfo partTransferInfo sourceId targetId damageType tags gameplayTags result triggersCriticalEffects executingSkillId actualDamage',
  receipt:
    'producedBy frame time event damageTags appliedDamageModifiers sourceId targetId skillMultiplierCalculation data',
  damageData:
    'transferredSourceId damageType value damageBeforeAbsorption actualDamage remainingHealth isCritical criticalMultiplier defenseMultiplier resistanceMultiplier weaknessShelterMultiplier runtimeExtensionMultiplier igniteMultiplier physicalInflictionMultiplier',
  poiseModifier: 'sourceId targetId finalDelta actualDelta ignorePoiseImmune cancelled',
  poiseReceipt: 'frame time event sourceId targetId data',
  poiseData:
    'calculationValue calculatedDamage requestedDelta actualDelta previousPoise currentPoise cancelled cancelledByImmunity poiseImmune ignorePoiseImmune brokePoise inPoiseRecovery hasPoiseBrokenTag',
  knot: 'previousKnotCount currentKnotCount',
};

function parameter(node) {
  if (node.type === 'Identifier') return node.name;
  if (
    node.type === 'AssignmentPattern' &&
    node.left.type === 'Identifier' &&
    node.right.type === 'ObjectExpression' &&
    !node.right.properties.length
  )
    return node.left.name + '={}';
  return '?';
}

// 沿用正式的构筑、技能上下文和回执端口。目标相关闭包改由每次命中的 Receiver 直接访问。
function bindDependencies(e, method) {
  const body = method.node.body.body;
  const factory = body.at(-1)?.argument;
  const [spread, ...properties] = factory?.properties ?? [];
  const replaced = new Set([
    'resolveTargetDependencies',
    'isTargetAlive',
    'canTargetDie',
    'emitHealthSourceEvent',
    'emitPoiseSourceEvent',
  ]);
  if (
    spread?.type !== 'SpreadElement' ||
    spread.argument.callee?.property?.id?.name !== 'damageTargetPorts' ||
    !properties.every(
      p => p.type === 'ObjectProperty' && !p.computed && p.key.type === 'Identifier',
    )
  )
    e.fail(method.node, 'Review damage dependencies');
  const remaining = properties.filter(p => !replaced.delete(p.key.name));
  if (replaced.size) e.fail(method.node, 'Review replaced damage callbacks');
  const keys = ['targetId', 'damageAttributes', ...remaining.map(p => p.key.name)];
  const setup = [
    e.slots(method.node),
    ...method.node.params.map((p, i) => e.bind(p, `arg(args,${i})`)),
    e.slots(method.node.body),
    ...body.slice(0, -1).map(s => e.statement(s)),
    `let damage_receiver = ${e.expr(spread.argument)};`,
  ];
  const layout = e.layouts.record(keys.map(k => e.literal(k)));
  const fields = [
    'h.fixed(damage_receiver,0)',
    'damage_receiver',
    ...remaining.map(p => e.expr(p.value)),
  ];
  return [...setup, `Ok(h.record(${layout},&[${fields.join(',')}]))`].join('\n');
}

function receiptLayout(e, slots, scales) {
  const names = [
    ...records.damageData.split(' '),
    ...`damageTransferMultiplier buffId buffOwnerId buffInstanceId sourceActionId skillType attack
    attackDetailRawBase attackDetailArmedBase attackDetailActualBase attackDetailMinimum attackDetailMaximum`.split(
      /\s+/,
    ),
    ...slots.map(key => 'attackDetailSlot:' + key),
    ...`attackDetailOperatorBase attackDetailWeaponBase attackDetailAttackPercent attackDetailFlatAttack
    attackDetailMainAttribute attackDetailSecondaryAttribute attackDetailStrength attackDetailAgility
    attackDetailIntellect attackDetailWill attackDetailStrengthCoefficient attackDetailAgilityCoefficient
    attackDetailIntellectCoefficient attackDetailWillCoefficient usesAttackSnapshot currentAttack baseDamage
    artsIntensityMultiplier artsIntensity additionalScaleMultiplier finisherMultiplier reactionDamageKind
    hitIdentity hitCriticalOverride canBreakWeakness breaksWeakness weaknessBreakStagger sourceLevel
    finalAttackValue standardCalculation skillMultiplierPercent skillMultiplierSourceKey
    calculationMultiplier damageScaleMultiplier`.split(/\s+/),
    ...scales,
    ...`canCritical criticalRate criticalDamageIncrease criticalExpectationMultiplier nonCriticalDamage
    criticalDamage expectedDamage enemyDefense enemyResistancePercent enemyBaseResistancePercent damageTakenMultiplier
    weaknessDamageMultiplier shelterDamageMultiplier directDamageMultiplier levelCoefficient resistancePercentMultiplier
    spellBurstType stepKey castId hitId`.split(/\s+/),
  ];
  if (new Set(names).size !== names.length) throw Error('Duplicate health damage field');
  const layout = e.layouts.record(names.map(k => e.literal(k)));
  const fields = names.map((name, i) =>
    name.includes(':') ? '' : `pub const ${snake(name).toUpperCase()}:usize=${i};`,
  );
  return `pub const FULL_DAMAGE:u16=${layout};pub const COUNT:usize=${names.length};
    pub mod field { pub const SLOTS:usize=${names.indexOf('attackDetailSlot:' + slots[0])};
    pub const SCALES:usize=${names.indexOf(scales[0])};${fields.join('\n')} }`;
}

// 从正式数据定义读取乘区、分类标签和属性表，不在 Rust 中按干员或元素另列白名单。
function staticTables(e) {
  const declarations = e.info.top.node.body
    .filter(s => s.type === 'VariableDeclaration')
    .flatMap(s => s.declarations);
  function variable(source, name) {
    const matches = declarations.filter(
      d => d.id.name?.replace(/\d+$/, '') === name && moduleAt(e.code, d) === source,
    );
    if (matches.length !== 1) throw Error('Review damage table ' + name);
    return matches[0];
  }
  function strings(array) {
    if (
      array?.type !== 'ArrayExpression' ||
      !array.elements.every(x => x?.type === 'StringLiteral')
    )
      throw Error('Expected an ordered list of damage constants');
    return array.elements.map(x => x.value);
  }
  const zones = strings(
    variable('packages/game-data-contract/src/modifiers.ts', 'DAMAGE_SCALE_ZONES').init,
  );
  const keys = zones.map(zone => 'damageScale:' + zone);
  const fields = [...keys, ...keys.flatMap(k => [k + ':attacker', k + ':defender'])];
  const slots = strings(
    variable('packages/game-data-contract/src/modifiers.ts', 'ATTRIBUTE_MODIFIER_SLOTS').init,
  );
  const stats = strings(
    variable('packages/game-data-contract/src/primitives.ts', 'OPERATOR_ATTRIBUTES').init,
  );
  const scaleKeys = strings(
    variable(root + 'damageScaleAttributes.ts', 'DAMAGE_SCALE_ATTRIBUTE_KEYS').init,
  );
  const constants = (name, items) =>
    `pub const ${name}:[V;${items.length}]=[${items.map(k => e.literal(k)).join(',')}];`;
  const groups = ['PHYSICAL_INFLICTION_TAGS', 'IGNITE_DAMAGE_TAGS'].map(name => {
    const table = variable(root + 'damageDecorationGroups.ts', name).init;
    if (table?.type !== 'NewExpression' || table.callee.name !== 'Set')
      e.fail(table, 'Expected a tag set');
    const tags = strings(table.arguments[0]);
    return `pub const ${name}:&[V]=&[${tags.map(x => e.literal(x)).join(',')}];`;
  });
  function lookup(name, entries, fallback = 'V::U', type = 'V') {
    const arms = entries.map(([key, value]) => e.textValue(key) + '=>' + value);
    return `#[inline] pub fn ${name}(key:V)->${type}{match key{${arms.join(',')},_=>${fallback}}}`;
  }
  function columns(table) {
    if (
      table?.type !== 'ObjectExpression' ||
      !table.properties.every(
        p => p.type === 'ObjectProperty' && p.key.type === 'Identifier' && !p.computed,
      )
    )
      throw Error('Expected literal damage attribute table');
    return table.properties.map(p => [p.key.name, p.value]);
  }
  function literal(node) {
    if (node?.type !== 'StringLiteral') throw Error('Expected literal damage attribute name');
    return e.literal(node.value);
  }
  const names = [
    ['damageScaleAttributes', 'SKILL_CLASSIFICATION_ATTRIBUTES', 'skill_attribute'],
    ['damageScaleAttributes', 'ABNORMAL_CLASSIFICATION_ATTRIBUTES', 'abnormal_attribute'],
    [
      'damageScaleAttributes',
      'TYPED_ATTRIBUTES',
      'typed_attributes',
      ['damageIncrease', 'enhanced', 'vulnerability'],
    ],
    [
      'damageResistance',
      'DAMAGE_RESISTANCE_ATTRIBUTES',
      'resistance_attributes',
      ['resistance', 'damageTaken'],
    ],
    ['staticPlayerDamageSnapshots', 'DAMAGE_INCREASE_ATTRIBUTE', 'damage_increase'],
    ['staticPlayerDamageSnapshots', 'STATIC_DAMAGE_INCREASE_ATTRIBUTE', 'static_increase'],
    [
      'src/core/combat/attributes/operatorAttackAttributes',
      'ATTACK_FACTOR_ATTRIBUTE_BY_OPERATOR_ATTRIBUTE',
      'factor',
    ],
    [
      'src/core/combat/attributes/operatorAttackAttributes',
      'EQUIPMENT_DAMAGE_SCALE_ATTRIBUTES',
      'equipment_scale',
    ],
  ].map(([file, name, fn, fields]) => {
    const rows = columns(variable(sourceOf(file), name).init);
    if (!fields)
      return lookup(
        fn,
        rows.map(([key, value]) => [key, literal(value)]),
      );
    const entries = rows.map(([key, value]) => {
      const row = new Map(columns(value));
      return [key, '[' + fields.map(f => literal(row.get(f))).join(',') + ']'];
    });
    return lookup(fn, entries, `[V::U;${fields.length}]`, `[V;${fields.length}]`);
  });
  const identity = variable(
    sourceOf('src/core/combat/attributes/combatAttributes'),
    'ATTRIBUTE_MODIFIER_IDENTITY',
  ).init;
  if (identity?.callee?.property?.name !== 'freeze') throw Error('Review damage modifier identity');
  names.push(
    lookup(
      'slot_identity',
      columns(identity.arguments[0]).map(([slot, n]) => {
        if (n.type !== 'NumericLiteral' || !Number.isFinite(n.value))
          throw Error('Expected numeric damage slot identity');
        return [slot, `V::num(${n.value}f64)`];
      }),
    ),
  );
  names.push(
    lookup(
      'scale_index',
      scaleKeys.map((key, i) => [key, `Some(${i})`]),
      'None',
      'Option<usize>',
    ),
  );
  const sources = e.sym(
    variable(sourceOf('src/core/combat/state/foundationState'), 'ATTRIBUTE_MODIFIER_SOURCES').id,
  );
  return `pub const ZONES:[V;${zones.length}]=[${zones.map(z => e.literal(z)).join(',')}];
    pub const STATS_LAYOUT:u16=${e.layouts.record(stats.map(k => e.literal(k)))};
    pub const SLOTS_LAYOUT:u16=${e.layouts.record(slots.map(k => e.literal(k)))};
    pub const BASE_MULTIPLIER:usize=${slots.indexOf('baseMultiplier')};
    pub const BASE_FINAL_ADDITION:usize=${slots.indexOf('baseFinalAddition')};
    ${constants('STATS', stats)}
    ${constants('SLOTS', slots)}
    ${constants('SCALE_KEYS', scaleKeys)}
    ${receiptLayout(e, slots, fields)}
    ${groups.join('\n')}
    pub const ATTRIBUTE_MODIFIER_SOURCES:usize=super::globals::${sources.rustName.toUpperCase()};
    ${names.join('\n')}`;
}

export class Damage {
  constructor(emitter) {
    this.emitter = emitter;
    this.ports = new NativePorts(emitter);
    this.pending = new Map();
    const classes = new Set([...emitter.info.classes.values()].map(c => c.name.name));
    this.enabled =
      hasActionGraph(classes) &&
      [
        'PlayerDamageOperationExecutor',
        'CombatResourceRuntime',
        'CombatVitalsRuntime',
        'HitIdentityIndex',
        'StandardPlayerDamageEnvironment',
        'AbilityEventDispatcher',
        'ComboSkillConditionRuntime',
        'PoiseBreakBuffRuntime',
      ].every(c => classes.has(c));
    if (!this.enabled) return;
    for (const [module, items] of Object.entries(functions))
      for (const [name, params] of Object.entries(items)) this.pending.set(name, [module, params]);
    for (const [cls, [module, items]] of Object.entries(methods))
      for (const [name, params] of Object.entries(items))
        this.pending.set(cls + '.' + name, [module, params]);
  }

  method(f) {
    if (!this.enabled || !f.source.startsWith('src/core/')) return;
    const method = f.node.type === 'ClassMethod' || f.node.type === 'ClassPrivateMethod';
    if (!method && (f.node.type !== 'FunctionDeclaration' || f.outer !== this.emitter.info.top))
      return;
    const prefix = f.node.type === 'ClassPrivateMethod' ? '#' : '';
    const name = method ? f.parentClass.name.name + '.' + prefix + f.name : f.name;
    const spec = this.pending.get(name);
    if (!spec) return;
    const [module, params] = spec;
    if (
      f.source !== sourceOf(module) ||
      f.node.static ||
      f.captures.length ||
      f.visitor ||
      f.local ||
      f.node.params.map(parameter).join(' ') !== params
    ) {
      this.emitter.fail(f.node, 'Review native damage binding ' + name);
    }
    this.pending.delete(name);
    if (name === 'StandardPlayerDamageEnvironment.#damageDependencies')
      return bindDependencies(this.emitter, f);
    const args = method ? ['h', 's'] : ['h'];
    f.node.params.forEach((_, i) => args.push(`arg(args,${i})`));
    return `damage::${snake(f.name)}(${args.join(',')})`;
  }

  emit() {
    if (!this.enabled) return '';
    if (this.pending.size)
      throw Error('Missing damage bindings: ' + [...this.pending.keys()].join(', '));
    const e = this.emitter;
    const layouts = Object.entries(records).map(([name, fields]) => {
      const id = e.layouts.record(fields.split(' ').map(k => e.literal(k)));
      return `pub const ${snake(name).toUpperCase()}:u16=${id};`;
    });
    return (
      `mod damage_tables { use super::{labels,V}; ${staticTables(e)} ${layouts.join('\n')} }` +
      this.ports.emit('damage', {
        read: `
        damageType finalAttackValue criticalRate criticalDamageIncrease criticalSample defense
        resistancePercent resistances percent damageTakenMultiplier weaknessDamageMultiplier
        shelterDamageMultiplier runtimeExtensionMultiplier igniteDamageMultiplier appliesIgniteDamageMultiplier
        physicalInflictionDamageMultiplier appliesPhysicalInflictionDamageMultiplier
        attack targetDamageTakenMultiplier attackScale calculationMultiplier canCritical parameters
        kind side attribute zone
        skillCastInfo sourceId targetId tags gameplayTags
        result executingSkillId buffs poiseBreakBuffs lifecycle alive automaticDeath
        target value weaknessBreakStagger
        clock receipt producedBy frame time
        mainBodyToPart lifeDrain resolveVitals readAttribute absorbDamage
        castId hitId
        calculationValue ignorePoiseImmune
        finalDelta actualDelta cancelled
        takeAttackSnapshot snapshot alwaysNext queryTargets resolveDefaultDamageTarget
        targetExists resolveSharedDamageTransfer mainBodyId
        subject event data projectileId abilityEntityId buffId ownerId operatorId enemyId pointId
        actionId sequence index instanceId executingGlobalBuff executingBuff actionOwnerAbilityEntity
        buffOwnerId buffInstanceId actionOwnerId executionActionId
        sourceOperatorId sourceActionId calculation damageAttributes blackboard
        level panel program defenderAttributes combatModifiers statModifiers stat source operation
        attackBeforeAttributeScalar attackDetail operatorBaseAttack weaponBaseAttack panelAttack
        mainAttribute secondaryAttribute attributes coefficients attackPercent flatAttack runtimeBase
        definitions rawValues raw armed minimum maximum modifiers
        damageTypes skillTypes skillType skillId slot damageToStaggeredEnemyIncrease breakingAttackDamageTakenMultiplier
        calculationAttribute attributeSource calculationValueScale calculationAddition
        attackScaleCalculation attackScaleSourceKey skillSettingFactor attackModifiers
        baseValue multiplier intensity additionalMultiplier originSkillType originCastId
        skillExecution skillCastId staggerBeforeDamage
        poiseRatio damageRatio partId vitals isAlive instantAttributeModifiers instantDamageScaleModifiers
        addition targetSide attributeTiming
        damageModifiers modifier buff definition id numberSource condition enabledSide processors
        timing targetHealthTypes scale values reference
        resolveNonRandomRuntimeSnapshot resolveHitMarks key hitIdentity hitCriticalOverride
        canBreakWeakness breaksWeakness emitWeaknessBreak randomMode criticalSamples
        stagger staggerOnlyWhenCasterControlled isSourceControlled valueMultiplier staggerMultiplier
        modifiersByAttribute poiseModifiers staggerDamagePercent
      `,
        write: 'actualDelta cancelled snapshot hasOutputDamageBattle',
        call: 'record execute nextCriticalSample',
        keys: `
        name RangeError fixed lifeDrain true attacker defender product normal abnormalAndBurst enhanced vulnerable
        normalAttack powerAttack plungingAttack dashAttack normalSkill comboSkill ultimateSkill
        fireBurst electricBurst cryoBurst natureBurst fireAbnormal fireAbnormalInitial electricAbnormal
        cryoAbnormal natureAbnormal shatter Fire Pulse Cryst Natural spellBurst physicalInfliction
        damageToStaggeredEnemyIncrease attribute zone criticalRate criticalDamageIncrease weaknessDamageMultiplier
        IgniteDamageScalar PhysicalInflictionDamageScalar shelterDamageMultiplier
        beforeTakeDamage beforeOutputDamage beforeKillEntity afterKillEntity takeDamage outputDamage
        DamageApplied take spellBurstType stepKey castId hitId
        beforeOutputPoiseDamage beforeTakePoiseDamage PoiseKnotBroken poiseKnotBreak takePoiseDamage
        poiseZero PoiseApplied dealDamage enemy operator kind target beforeDamageAction hitCriticalOverride
        action globalBuff buff godEntity abilityEntity spatialPoint receipt modifier battle hit
        AbilityEntitySpawned ProjectileLaunched BuffCreated GlobalBuffCreated
        equipment attack percent flat baseMultiplier baseFinalAddition baseAddition addition
        staticDamageIncrease damageScale damageBonus Atk Def expected
        standard breakingAttack definite dealStagger beforeCalculateDamage canBreakWeakness
        beforeCalculation afterCalculation multiplyValue instantAttribute instant damage slot
        buff_common_affixes_skillimbue_atk combo
        poise PoiseDamageOutputScalar PoiseDamageTakenScalar
      `,
        classes: {
          HitIdentityIndex: { slots: '#objects #occurrences' },
          DerivedObjectOccurrences: { slots: '#counts' },
          CombatAttributeSet: {
            construct: true,
            slots: '#state #revision',
            methods: 'clearInstantModifiers define addModifier',
          },
          CombatBuff: { slots: '#state instanceId definition sourceId' },
          StandardPlayerDamageEnvironment: {
            slots: '#enemies',
            methods: '#entityBuffContainer #requireOperatorVitals #beginPoiseBreak',
          },
          PoiseBreakBuffRuntime: { methods: 'consumeFinisher' },
          CombatBuffContainer: {
            methods: 'absorbDamage',
            slots: '#state #damageBindings #poiseBindings #memberBindings attributes',
          },
          ActionBlackboard: { methods: 'getValueCalculation getArtsIntensityFactor' },
          PlayerDamageOperationExecutor: {
            slots: 'dependencies',
            methods: '#attackerExecutor #attackerId #queryTargets',
          },
        },
        functions: `
        supportsLifeDrainCalculation runtimeTargetEntityId runtimeTargetFromEntityId
        requireOperationState explicitDamageQuery valueInputBlackboardKey
        limitValueCalculation resolveOperationPartTransferInfo copyEnemyPartTransferInfo
        skillSettingBaseCalculation resolveBuffModifierNumber deriveHitId resolveActionValueOperand
      `,
      })
    );
  }
}
