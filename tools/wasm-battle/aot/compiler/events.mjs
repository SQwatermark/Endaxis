import { NativePorts } from './ports.mjs';
import { hasActionGraph } from './actions.mjs';
import { moduleAt, snake } from './symbols.mjs';

const root = 'src/core/combat/';
const functions = {
  'actions/modifierConditionRuntime': {
    createModifierConditionRuntime: 'sequence runtime bind state',
  },
  'events/abilityEventExecution': {
    registerAbilityEvent: 'state event phase handlerId priority=0',
    unregisterAbilityEvent: 'state event phase registrationId',
    dispatchPhase: 'entries resolve context',
    dispatchAbilityEvent: 'state context resolve skillListeners comboListener',
  },
  'events/abilityEventActionContext': {
    hasAbilityEventActionContextBinding: 'event',
    resolveAbilityEventActionContextBinding: 'event',
  },
  'buffs/buffApplicationEvents': { publishBeforeBuffImmunity: 'event hooks' },
};
const classes = {
  EventContextConditionExecutor: [
    'events/eventContextConditionExecutor',
    { execute: 'step context', evaluate: 'condition context' },
  ],
  AbilityEventDispatcher: [
    'events/abilityEventDispatcher',
    {
      hasListeners: 'event',
      dispatch: 'context skillListeners comboListener',
      subscribe: '{event,phase,priority=0} handler saved',
      bindSubscription: 'reference handler',
      bindSubscriptionFor: 'event reference handler',
    },
  ],
  ComboSkillConditionRuntime: [
    'skills/comboSkillConditionRuntime',
    {
      registerPendingCondition: 'options',
      hasListeners: 'event',
      onAbilityEvent: 'event',
    },
  ],
  StandardPlayerDamageEnvironment: [
    'runtime/standardPlayerDamageEnvironment',
    {
      eventsFor: 'entityId',
      '#resolveAbilityEventRuntimeActionContext': 'event',
      '#emitInfliction': 'entityId event payload',
      '#emit': 'entityId event payload',
      '#publish': 'entityId published',
      '#collectBuffBlackboard': 'ownerId definition sourceId blackboard modifiedKeys skillCastInfo',
      '#emitBuffFinished': 'ownerId buff reason skillCastInfo',
      '#emitBuffEnhanceChanged': 'ownerId buff layerCount reason skillCastInfo',
      '#needsBuffFrameEndEvent': 'entityId event',
      '#flushBuffFrameEndEvents': '',
    },
  ],
};

const records = {
  candidate: 'options blackboard targets captureBlackboard',
  release: 'dispose',
  modifierOverrides: 'event actionInputTargets currentTarget modifierContext',
  modifierCondition: 'runtimeState execute',
  tagCondition: 'kind target tagQueryType tags',
  phases: 'callback action skill combo',
  subscription: 'id handlerId priority',
  reference: 'state event phase id',
  handle: 'subscriptions dispose',
  event: 'event payload',
  binding: 'inputTargetId triggerTargetId',
  targets: 'inputTarget triggerTarget',
  context: 'blackboard targetContext actionInputTargets actionOwnerId actionSourceId event',
  pending: 'event inputTargets triggerTargets assignPairs',
  termination: 'isTerminated',
  collect: 'targetId sourceId buffId buffTags blackboard modifiedKeys skillCastInfo',
  finished: 'buff skillCastInfo sourceId targetId buffId buffTags reason',
  enhanced: 'sourceId buff buffId buffTags layerCount skillCastInfo reason',
  batch: 'pending',
  frameEnd: 'event buff payload',
};

function parameter(p) {
  if (p.type === 'Identifier') return p.name;
  if (p.type === 'AssignmentPattern' && p.right.type === 'NumericLiteral')
    return parameter(p.left) + '=' + p.right.value;
  if (p.type === 'ObjectPattern' && p.properties.every(item => item.shorthand))
    return '{' + p.properties.map(item => parameter(item.value)).join(',') + '}';
  return '?';
}

// 目标端点来自数据契约。连携只接收环境的两个 switch 转发的事件，不随契约的扩展自动扩大。
function routes(e, environment) {
  const table = e.info.top.node.body
    .filter(s => s.type === 'VariableDeclaration')
    .flatMap(s => s.declarations)
    .find(
      d =>
        d.id.name === 'ABILITY_EVENT_ACTION_CONTEXT_BINDINGS' &&
        moduleAt(e.code, d) === 'packages/game-data-contract/src/abilityEvents.ts',
    )?.init;
  if (table?.type !== 'ObjectExpression') throw Error('Review ability-event context table');
  function endpoint(item, name) {
    const value = item.value.properties.find(p => p.key.name === name)?.value;
    if (value?.type === 'NullLiteral' && name === 'triggerTarget') return 'None';
    if (value?.type !== 'StringLiteral' || !['eventSource', 'eventTarget'].includes(value.value))
      e.fail(item, 'Review ability event endpoint ' + name);
    const port = 'Endpoint::' + (value.value === 'eventSource' ? 'Source' : 'Target');
    return name === 'inputTarget' ? port : 'Some(' + port + ')';
  }
  const bindings = table.properties.map(item => {
    if (item.key?.type !== 'Identifier' || item.value.type !== 'ObjectExpression')
      e.fail(item, 'Review ability event binding');
    return (
      e.textValue(item.key.name) +
      ' => Some(Binding { input: ' +
      endpoint(item, 'inputTarget') +
      ', trigger: ' +
      endpoint(item, 'triggerTarget') +
      ' }),'
    );
  });
  function triggers(field) {
    const listener = environment.fields.find(f => f.key.id?.name === field)?.value;
    const body = listener?.properties?.find(p => p.key.name === 'onAbilityEvent')?.value.body.body;
    const statement = body?.[0];
    if (
      body?.length !== 1 ||
      statement.type !== 'SwitchStatement' ||
      statement.discriminant.property?.name !== 'event' ||
      !statement.cases.every(
        (c, i) =>
          c.test?.type === 'StringLiteral' &&
          (i + 1 < statement.cases.length
            ? !c.consequent.length
            : c.consequent.length === 1 &&
              c.consequent[0].expression?.callee.property?.name === 'onAbilityEvent'),
      )
    )
      e.fail(environment.node, 'Review ' + field + ' event routing');
    return statement.cases.map(c => e.textValue(c.test.value)).join('|');
  }
  return `
    pub fn binding(event:V)->Option<Binding>{
      match event { ${bindings.join('\n')} _ => None }
    }
    pub fn forwards(event:V, infliction:bool)->bool {
      if infliction { matches!(event,${triggers('inflictionComboListener')}) }
      else { matches!(event,${triggers('comboListener')}) }
    }`;
}

// 同一轮转换读取 readAbilityEvent 的实参，不在 Rust 重复维护每组事件名称。
function eventGroups(e) {
  const variables = e.info.top.node.body
    .filter(s => s.type === 'VariableDeclaration')
    .flatMap(s => s.declarations);
  const groups = new Map(
    variables
      .filter(d => moduleAt(e.code, d) === root + 'events/combatAbilityEvent.ts')
      .map(d => [d.id.name, d.init]),
  );
  function names(node) {
    if (node.type === 'StringLiteral') return [e.textValue(node.value)];
    const array = node.type === 'SpreadElement' && groups.get(node.argument.name);
    if (array?.type !== 'ArrayExpression') e.fail(node, 'Review event group');
    return array.elements.flatMap(names);
  }
  const predicates = [
    'skill',
    'damage',
    'kill',
    'buff',
    'characterInfliction',
    'infliction',
    'spellBurst',
    'physical',
    'heal',
    'custom',
    'spGain',
  ].map(group => {
    const reader = groups.get(group + 'AbilityEvent');
    if (reader?.callee?.name !== 'readAbilityEvent')
      throw Error('Review ability event reader ' + group);
    return `#[inline] pub fn ${snake(group)}(name:V)->bool{matches!(name,${reader.arguments.flatMap(names).join('|')})}`;
  });
  const values = variables.find(
    d =>
      d.id.name === 'NATIVE_ELEMENT_VALUES' &&
      moduleAt(e.code, d) === root + 'infliction/elementalInfliction.ts',
  )?.init;
  if (values?.type !== 'ObjectExpression') throw Error('Review event element values');
  const arms = values.properties.map(p => {
    if (p.key.type !== 'Identifier' || p.computed || p.value?.type !== 'NumericLiteral')
      e.fail(p, 'Review event element value');
    return e.textValue(p.key.name) + '=>V::num(' + p.value.value + 'f64)';
  });
  return (
    predicates.join('\n') + `pub fn native_element(key:V)->V {match key{${arms.join(',')},_=>V::U}}`
  );
}

export class Events {
  constructor(emitter) {
    this.emitter = emitter;
    this.ports = new NativePorts(emitter);
    this.classes = new Map([...emitter.info.classes.values()].map(c => [c.name.name, c]));
    this.enabled =
      hasActionGraph(this.classes) && Object.keys(classes).every(name => this.classes.has(name));
    this.pending = new Map();
    if (!this.enabled) return;
    for (const [file, items] of Object.entries(functions))
      for (const [name, args] of Object.entries(items)) this.pending.set(name, [file, args]);
    for (const [owner, [file, items]] of Object.entries(classes))
      for (const [name, args] of Object.entries(items))
        this.pending.set(owner + '.' + name, [file, args]);
  }

  method(f) {
    if (!this.enabled || !f.source.startsWith(root)) return;
    const cls = f.node.type === 'ClassPrivateMethod' || f.node.type === 'ClassMethod';
    if (!cls && (f.node.type !== 'FunctionDeclaration' || f.outer !== this.emitter.info.top))
      return;
    const key = cls
      ? f.parentClass.name.name + '.' + (f.node.type === 'ClassPrivateMethod' ? '#' : '') + f.name
      : f.name;
    const binding = this.pending.get(key);
    if (!binding) return;
    const [file, signature] = binding;
    if (
      f.source !== root + file + '.ts' ||
      f.node.static ||
      f.captures.length ||
      f.local ||
      f.visitor ||
      f.node.params.map(parameter).join(' ') !== signature
    )
      this.emitter.fail(f.node, 'Review event binding ' + key);
    this.pending.delete(key);
    const args = cls ? ['h', 's'] : ['h'];
    args.push(...f.node.params.map((_, i) => `arg(args,${i})`));
    const name =
      key === 'ComboSkillConditionRuntime.hasListeners' ? 'has_combo_listeners' : snake(f.name);
    return `events::${name}(${args.join(',')})`;
  }

  emit() {
    if (!this.enabled) return '';
    if (this.pending.size)
      throw Error('Missing event bindings: ' + [...this.pending.keys()].join(', '));
    const e = this.emitter;
    const recordsRust = Object.entries(records).map(([name, fields]) => {
      const id = e.layouts.record(fields.split(' ').map(field => e.literal(field)));
      return `pub const ${snake(name).toUpperCase()}:u16=${id};`;
    });
    const board = this.classes.get('ActionBlackboard');
    const bind = board.node.body.body.find(m => m.static && m.key.name === 'bindRuntimeState');
    const f = e.info.functions.get(bind);
    if (!f || f.captures.length || f.local || f.node.params.map(parameter).join(' ') !== 'state')
      e.fail(board.node, 'Review restored event blackboard binding');
    return (
      `mod event_tables {
      use super::{labels,Heap,V,R,globals};
      use crate::battle::events::{Binding,Endpoint};
      ${recordsRust.join('\n')}
      ${routes(e, this.classes.get('StandardPlayerDamageEnvironment'))}
      ${eventGroups(e)}
      pub fn blackboard(h:&Heap,state:V)->R{
        super::${f.rustName}(h,V::U,${e.read(e.sym(board.name))},&[state])
      }
    }` +
      this.ports.emit('events', {
        read: `
        event phase state phases callback action skill combo nextRegistrationId priority handlerId id payload sourceId targetId
        blackboard operations sequence executionTrace recorder ownerId directBlackboard initialValues entityBlackboard
        isOwnerAlive isOwnerSilenced currentComboCooldown resolveTarget onPending groups
        beforeOutput beforeAdded termination isTerminated definition applyTags enhanceAttempted
        shared buffFrameEndEvents pending layers buff instanceId runtimeState buffId skillCastInfo skillCastId
        frame layerCount identity lifecycle finished
        kind context actionInputTargets currentTarget modifierContext input
        parameters key outputKey useDirectValue directValue multiplier addition modifiedKeys
        overrideEnvironmentSkillCastInfo saveCurrentBuffDamageSkillCastId
        target partTransferInfo mainBodyToPart currentMainBodyId entityTags tagQueryType tags
        saveToContextKey targetContext reasons reason skillTags originSkillTags element executingSkillElement
        damageTypes hasCurrentBuffDamageSkillCastId getBuffAffixSkillCastId damageType gameplayTags match
        buffFinishContext finishReason resolveCurrentSkillType queryTargets skillTypes normalSkillSubType originSkillType
        value operator isInPerfectDodgeCooldown ignoreImmuneLevel skillType eventName eventParam
        elements burstType type types skillIds skillId executingBuff getCurrentBuffAffixSkillCastId
        buffIds buffIdOutputKey buffTags sources source gainKinds gainKind requestedHealing actualHealing
        overHealKey finalHealKey realHealKey refreshCurrentBuffAttributeModifiers
      `,
        write:
          'nextRegistrationId pending actionInputTargets currentTarget modifierContext isTerminated',
        call: 'onAbilityEvent observeCall evaluate',
        keys: `
        action callback skill combo battle name TypeError trigger comboCandidate
        isExtra termination finishedBuff buffEndsEarly early ignite
        buffEnhanceChanged collectAddedBuffBlackboard collectOutputBuffBlackboard
        takeDamage outputDamage takeCriticalDamage outputCriticalDamage
        buffConsumed buffAbsorbed buffConsumedFrameEnd buffAbsorbedFrameEnd
        buff layers layerCount isFinished blackboard runtimeState instanceId
        damage heal poise kind inputTarget actionInputTargets entityTagMatch event
        storeCollectedBuffValue modifyCollectedBuffValue changeOriginSkillToEventContextSkill terminateAddingBuff
        beforeAddedBuffBeforeImmune beforeOutputBuffBeforeImmune eventTransferredPartTagsMatch
        skillInterruptReasonIn skillInterrupted eventSkillTagsMatch skillDamageTypeIn eventDamageSkillCastRecorded
        eventSkillCastMatchesBuffSource eventDamageTypeIn eventDamageTagsMatch eventDamageGameplayTagsMatch
        eventHealTagsMatch eventBuffFinishReasonIn eventAbilityEntityFinishReasonIn abilityEntitySpawned
        abilityEntityFinished abilityEntitySelfFinished currentSkillTypeIn originSkillTypeIn beforeDamageAction beforeOutputDamage
        eventConsumedBuffLayerCompare eventBuffEnhanceLayerCompare eventProjectilePerfectDodgeCooldownEquals
        eventProjectileIgnoreImmuneLevelCompare beforeHitByProjectile eventSkillTypeIn eventCustomAbilityNameMatch
        eventInflictionElementIn eventPhysicalInflictionTypeIn airborne knockDown fracture crush eventSkillIdIn
        eventBuffIdMatch eventBuffEndedEarly eventBuffTagsMatch eventSpGainMatch eventOverheal
      `,
        classes: {
          AbilityEventDispatcher: { slots: '#state #handlers', construct: true },
          StandardPlayerDamageEnvironment: {
            slots: 'runtimeState comboConditions #events #eventStates #buffReceipts',
            methods: '#requireClock',
          },
          ComboSkillConditionRuntime: { slots: '#registrations disableTriggerComboSkill' },
          RuntimeTargetContext: {
            slots: 'runtimeState',
            methods: 'setSingle set',
            construct: true,
          },
          ActionBlackboard: {
            construct: true,
            methods: 'snapshot assign getNumber assignDynamic assignDynamicUnconditionally',
          },
          EventContextConditionExecutor: {
            slots: 'dependencies',
            methods: '#matchesNormalSkillSubType',
          },
          CombatActionSequenceRuntime: { methods: 'createSequence' },
          ActionGraphExecution: { methods: 'executeInstant' },
        },
        functions: `isCriticalDamagePayload isSkillCooldownReady singleTargetList runtimeTargetFromEntityId
          runtimeTargetEntityId firstRuntimeEntityTarget inheritCombatOperationContext
          resolveActionValueOperand readRequiredActionNumber compareCombatNumbers spellBurstElement`,
      })
    );
  }
}
