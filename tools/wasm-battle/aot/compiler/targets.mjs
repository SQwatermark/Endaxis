import { NativePorts } from './ports.mjs';
import { snake } from './symbols.mjs';

const combat = 'src/core/combat/';
const identity = 'src/core/game-data/logicalAbilityEntity.ts';
const context = combat + 'abilities/runtimeTargetContext.ts';
const executor = combat + 'abilities/targetContextOperationExecutor.ts';
const entities = combat + 'abilities/logicalAbilityEntityRuntime.ts';
const assembly = combat + 'runtime/combatRuntimeAssembly.ts';

const functions = {
  [identity]: {
    firstRuntimeEntityTarget: 'targets',
    logicalAbilityEntityRuntimeId: 'instanceId',
    hasEnemyPrefix: 'id',
    isEnemyInstanceId: 'id',
    runtimeTargetFromEntityId: 'entityId',
    runtimeTargetEntityId: 'target',
    singleTargetList: 'target',
  },
  [combat + 'enemies/enemyTargetSelection.ts']: {
    selectMainEnemyTarget: 'selection frame present',
  },
  [combat + 'abilities/targetFaction.ts']: {
    isAntiFaction: 'source target',
    isFactionTargetUnmarkable: 'source target matches',
  },
  [context]: {
    resolveOperationPartTransferInfo: 'context',
    copyEnemyPartTransferInfo: 'inherited currentMainBodyId partId',
    setRuntimeTargetGroup: 'state key targets',
    sameRuntimeTarget: 'left right',
    includesRuntimeTarget: 'targets target',
  },
  [executor]: { resolveDirectActionTargets: 'query context casterId' },
};

const members = {
  RuntimeTargetContext: [
    context,
    {
      set: 'key targets',
      setSingle: 'key target',
      snapshot: '',
      withTrigger: 'target execute',
      getOptional: 'key',
    },
  ],
  TargetContextOperationExecutor: [
    executor,
    {
      execute: 'step context',
      excludeTargets: 'targets excludedTargets',
      findCharacterTeamTargets: 'step context',
      selectLowestHealthRatio: 'operatorIds query',
      evaluate: 'condition context',
      filterTargetsByTags: 'targets filters',
      queryTargets: 'query context',
    },
  ],
  LogicalAbilityEntityRuntime: [
    entities,
    {
      mainBody: 'target',
      filterHitBoxParts: 'targets inputTarget normalAttack',
      channelingCountTarget: 'target',
      resolvePartBuffSource: 'target',
      exclusionTarget: 'target',
    },
  ],
  CombatRuntimeAssembly: [
    assembly,
    {
      queryEnemiesByTags: 'query',
      defaultEnemyTarget: '',
      queryFactionHitBox: 'owner query context operatorId',
    },
  ],
};

/** 只在完整战斗环境中接管目标选择。查询依赖沿用创建执行器时装配的实体目录。 */
export class Targets {
  constructor(emitter) {
    this.emitter = emitter;
    this.ports = new NativePorts(emitter);
    const names = new Set([...emitter.info.classes.values()].map(c => c.name.name));
    this.enabled = Object.keys(members).every(name => names.has(name));
    this.bound = new Set();
  }

  method(f) {
    if (!this.enabled) return;
    const e = this.emitter;
    const params = ['h'];
    let signature;
    if (f.node.type === 'FunctionDeclaration' && f.outer === e.info.top) {
      const group = functions[f.source];
      if (!group || !Object.hasOwn(group, f.name)) return;
      signature = group[f.name];
    } else {
      const name = f.parentClass?.name.name;
      if (
        !['ClassMethod', 'ClassPrivateMethod'].includes(f.node.type) ||
        !Object.hasOwn(members, name)
      )
        return;
      const [file, methods] = members[name];
      if (file !== f.source || !Object.hasOwn(methods, f.name)) return;
      signature = methods[f.name];
      params.push('s');
    }
    if (
      f.node.static ||
      f.captures.length ||
      f.local ||
      f.visitor ||
      this.bound.has(f.name) ||
      f.node.params.map(p => p.name).join(' ') !== signature
    ) {
      e.fail(f.node, 'Review native target binding ' + f.name);
    }
    this.bound.add(f.name);
    params.push(...f.node.params.map((_, i) => `arg(args,${i})`));
    return `targets::${snake(f.name)}(${params.join(',')})`;
  }

  emit() {
    if (!this.enabled) return '';
    const required = [
      'queryTargets',
      'defaultEnemyTarget',
      'queryFactionHitBox',
      'filterHitBoxParts',
      'firstRuntimeEntityTarget',
      'runtimeTargetEntityId',
      'resolveDirectActionTargets',
      'execute',
      'evaluate',
    ];
    const missing = required.filter(name => !this.bound.has(name));
    if (missing.length) throw Error('Missing native target bindings ' + missing.join(', '));
    const e = this.emitter;
    const layouts = {
      operator: 'kind operatorId',
      enemy: 'kind enemyId',
      ability: 'kind instanceId',
      point: 'kind pointId',
      god: 'kind',
      tags: 'tags tagQueryType',
      byTags: 'kind tagQueryType tags',
      byBuff: 'kind tags tagQueryType',
      matcher: 'kind buffIds',
      partInfo: 'currentMainBodyId mainBodyToPart',
    };
    const records = Object.entries(layouts).map(([name, fields]) => {
      const layout = e.layouts.record(fields.split(' ').map(key => e.literal(key)));
      return `pub const ${snake(name).toUpperCase()}:u16=${layout};`;
    });
    return (
      this.ports.emit('targets', {
        read: `kind target key enemyId operatorId instanceId pointId groups targetContext actionInputTargets
        actionOwnerId actionSourceId order switches frame targetId reverse enemyPrograms scope tags tagQueryType
        runtimeState instances faction targetFactions factionTarget checkAlive containsUnmarkable skillAvailabilityTags
        container queryType skillCastInfo originSkillId nativeSkillType replacePartsWithMainBodies state soul
        canBeHitIndividually halfBlockAngle onlyHitByNormalAttack mainBody canBeDirectlyBuffed
        asIndividualInExcludeTargetProcessor enemyInstances mainTarget typhoeaArcherySelected
        source targets center threshold operator blackboard hasMatchingBuff query requireBuff owner
        findAbilitySystemSource factionHitBox partBuffSource ownerSoul abilityEntityTarget count
        excludeTargets parentTargets enemiesByTags buffIds listUnfinishedProjectiles characterTeam
        excludeOwner listOperatorIds isOperatorControlled directionTarget nextSpatialPointId sameSourceSkillCast
        skillCastId ownerSpawned objectType ownerSpawnedProjectiles matchesTags exclusionTarget parameters
        selection excludeCaster excludeCurrentTarget currentTarget excludedContextKey saveToContextKey
        resolveVitals health maxHealth entityLifeState excludeDeadEntity value outputKey lessThan distance
        first second parent child objectTypes resolveAbilityEntityObjectType
        hasPosition processPullTarget sourcePoint destination alwaysNext targetType index sourceContextKey
        height startHeightOffset maxDistance mainBodyToPart squadSlotCount readSquadSlot slotIndex
        convertEntitiesToPositions origin sources partTransferInfo currentMainBodyId event payload`,
        write: 'nextSpatialPointId',
        call: 'getOptional get set setSingle getQuery matchesEntityTags getNumber assignDynamicUnconditionally',
        keys: `enemy operator spatialPoint godEntity abilityEntity name RangeError alive dead unknown
        invalid neutral good bad IsUnMarkable IsUnMarkableAnti IsUnMarkableAlly global ally attack
        context trigger partTransferInfo inputTarget owner source fixed typhoeaArcherySelected battleMainTarget distanceFilter tagFilter
        buffFilter abilitySystemSource factionHitBox partBuffSource ownerSoul abilityEntityTarget limit
        exclude intersection smartTargetByBuff smartTargetByTag enemyByTags unfinishedProjectiles
        characterTeam mainCharacter fixedPoint mainTarget ownerSpawned hasAll id sourceSkillCastId ownerId
        controlledOperator allOperators entityCountCompare targetDistance targetObjectTypeMatch targetsEqual
        blowOffEnemy pushBack pull saveTargetDistance pickContextTarget physicsCast saveTransferredSource
        findNextAliveCharacterBySquadSlot findCharacterBySquadSlot findTargets copyContextTargets
        findCharacterTeamTargets createSpatialPointTargets enemyPart character`,
        classes: {
          RuntimeTargetContext: { source: context, slots: 'runtimeState' },
          TargetContextOperationExecutor: {
            source: executor,
            slots: 'operatorId queries runtimeState',
          },
          LogicalAbilityEntityRuntime: {
            source: entities,
            slots: '#instances runtimeState',
            methods: 'faction',
          },
          CombatRuntimeAssembly: {
            source: assembly,
            slots:
              '#options #enemyTargeting #operatorOrder clock projectileLifetimes abilityEntities combatSkillPrograms',
            methods:
              '#enemyPresent #queryEntityLifeState #canHitTarget #selectorBuffContainer #resolveBuffTargetById',
          },
          CombatSkillPrograms: {
            source: combat + 'skills/combatSkillPrograms.ts',
            methods: 'get findBySkillId',
          },
        },
        functions:
          'resolveActionValueOperand resolveCombatObjectType matchesCombatObjectType resolveOperationPartTransferInfo createRuntimeTargetContextState',
      }) + `mod target_layouts { ${records.join('\n')} }`
    );
  }
}
