import { NativePorts } from './ports.mjs';
import { moduleAt } from './symbols.mjs';

const source = 'src/core/combat/actions/actionGraphExecution.ts';
const sequence = 'src/core/combat/actions/combatActionSequenceRuntime.ts';
const buffSource = 'src/core/combat/buffs/buffOperationExecutor.ts';
const dispatch = 'src/core/combat/actions/combatOperationDispatch.ts';
const methods = {
  bind: ['id node'],
  run: ['phase deltaTime=0 reason root=this', 'run(h,s,args)'],
  tryExecute: ['', 'execute(h,s,false)'],
  executeInstant: ['', 'execute(h,s,true)'],
  reset: ['reason', 'reset(h,s,arg(args,0))'],
  tick: ['deltaTime', 'tick(h,s,arg(args,0))'],
  end: ['', 'end(h,s)'],
};
const operations = { tryExecute: 'Execute', end: 'End', reset: 'Reset' };

const hostMethods = {
  ActionGraphExecution: {
    constructor: ['program entry invocation host state callSite macro', 'init_graph'],
    createRuntimeInstance: ['', 'create_instance'],
    child: ['id port entry state host dynamicId program macro', 'child'],
    identity: ['id', 'identity'],
    evaluation: ['input consumer inputPath', 'evaluation'],
  },
  CombatActionSequenceRuntime: {
    constructor: [
      'operations context hooks semanticEvents ownerOperatorId sequenceHostState',
      'init_runtime',
    ],
    createGraphSequence: [
      'program entry invocation operationContext state',
      'create_graph_sequence',
    ],
    createSequence: ['sequence operationContext state', 'create_sequence'],
  },
  SequenceGraphHost: {
    constructor: ['runtime context', 'init_host'],
    forContext: ['context', 'for_context'],
    canExecute: ['', 'can_execute_host'],
    withTarget: ['target asInput', 'with_target'],
    withSavedInput: ['target', 'with_saved_input'],
    selectTargets: ['selection input', 'select_targets'],
    targets: ['parameters', 'targets'],
  },
};

// 内部创建与外部 new 共用构造器。类的新增字段需要连同初始化顺序一起审查。
function graphConstructors(e) {
  const classes = [
    [
      'graph',
      'ActionGraphExecution',
      'runtimeState #bindings #next #idleAfterTick #evaluations program host macro',
    ],
    [
      'runtime',
      'CombatActionSequenceRuntime',
      '#host operations context hooks semanticEvents ownerOperatorId sequenceHostState',
    ],
    ['host', 'SequenceGraphHost', 'trace observeCondition runtime context'],
  ];
  return classes
    .map(([key, name, fields]) => {
      const cls = [...e.info.classes.values()].find(c => c.name.name === name);
      const init = e.info.functions.get(cls.ctor);
      if (
        cls.node.superClass ||
        init.captures.length ||
        init.local ||
        cls.offsets.size !== fields.split(' ').length
      )
        e.fail(cls.node, 'Review native constructor ' + name);
      return `#[inline] pub fn new_${key}(h:&Heap,args:&[V])->R{
      let o=h.from_prototype(h.prototype(${e.read(e.sym(cls.name))}));
      ${init.rustName}(h,V::U,o,args)?;
      Ok(o)
    }`;
    })
    .join('\n');
}

// 只有真正启用执行追踪后才构造观察函数，保留原 trace 回调的参数和求值顺序。
function traceBinding(e, n, check) {
  const statements = n.body.body;
  const trace = statements[2]?.declarations?.[0];
  const guard = statements[3];
  check(
    statements.length === 4 &&
      trace?.id?.name === 'trace' &&
      trace.init?.property?.name === 'executionTrace' &&
      guard?.test?.name === 'trace' &&
      !guard.alternate,
  );
  return [
    'let trace=actions::setup::init_host(h,s,args)?;',
    'if !h.truth(trace){return Ok(V::U);}',
    e.slots(n),
    ...n.params.map((p, i) => e.bind(p, `arg(args,${i})`)),
    e.slots(n.body),
    e.bind(trace.id, 'trace'),
    e.statement(guard.consequent),
    'Ok(V::U)',
  ].join('\n');
}

function parameter(p) {
  if (p.type === 'Identifier') return p.name;
  if (p.type === 'AssignmentPattern' && p.left.type === 'Identifier') {
    if (p.right.type === 'ThisExpression') return p.left.name + '=this';
    if (p.right.type === 'NumericLiteral') return p.left.name + '=' + p.right.value;
  }
  return '?';
}

// 从契约和条件分发表读取 kind。领域名称与 Rust Domain 一一对应，新增领域会触发编译错误。
function routes(e, name, source) {
  const init = e.info.top.node.body
    .filter(s => s.type === 'VariableDeclaration')
    .flatMap(d => d.declarations)
    .find(d => d.id.name === name && moduleAt(e.code, d) === source)?.init;
  if (init?.type !== 'ObjectExpression') throw Error('Review combat route table ' + name);
  return init.properties.map(p => {
    if (
      p.type !== 'ObjectProperty' ||
      p.computed ||
      p.key.type !== 'Identifier' ||
      p.value.type !== 'StringLiteral'
    )
      e.fail(p, 'Review combat route ' + name);
    return [p.key.name, p.value.value];
  });
}

// createOperationData 的分支只由定义决定。一次生成配方，每次实例化都创建独立状态，
// 恢复时只检查种类，不为即将舍弃的初值分配数组。
function operationStateCode(e, f) {
  const n = f.node;
  const [readKind, dispatch, empty] = n.body.body;
  const review = node => e.fail(node ?? n, 'Review action state initializer');
  if (
    n.params.length !== 1 ||
    n.params[0].name !== 'step' ||
    n.body.body.length !== 3 ||
    dispatch.type !== 'SwitchStatement' ||
    dispatch.discriminant.name !== 'kind' ||
    empty.argument?.name !== 'STATELESS_ACTION_DATA' ||
    f.captures.length
  )
    review(n);
  const state = expression => {
    const props = expression?.properties;
    if (
      expression?.type !== 'ObjectExpression' ||
      props[0]?.key?.name !== 'kind' ||
      props[0].value?.name !== 'kind' ||
      props.some(p => p.computed || p.key?.type !== 'Identifier')
    )
      review(expression);
    const initial = props
      .slice(1)
      .map(({ value: v }) => {
        if (v.type === 'ArrayExpression' && !v.elements.length) return 'list';
        if (v.type === 'NullLiteral') return 'null';
        if (v.type === 'BooleanLiteral' && v.value === false) return 'false';
        if (v.type === 'NumericLiteral' && v.value === 0) return 'zero';
        review(v);
      })
      .join(' ');
    const variant = {
      '': 'Kind',
      list: 'EmptyList',
      null: 'EmptyReference',
      false: 'Disabled',
      zero: 'Counter',
      'false list': 'RegistrationList',
    }[initial];
    if (!variant) review(expression);
    const layout = e.layouts.record(props.map(p => e.literal(p.key.name)));
    return 'OperationState::Record{layout:' + layout + ',initial:InitialData::' + variant + '}';
  };
  const arms = [],
    labels = [];
  for (const item of dispatch.cases) {
    if (item.test?.type !== 'StringLiteral') review(item);
    labels.push(e.textValue(item.test.value));
    const [result, stop] = item.consequent;
    if (!result) continue;
    let recipe;
    if (result.type === 'ReturnStatement' && !stop) {
      recipe = state(result.argument);
    } else if (
      result.type === 'IfStatement' &&
      !result.alternate &&
      result.consequent.type === 'ReturnStatement' &&
      stop?.type === 'BreakStatement' &&
      item.consequent.length === 2
    ) {
      recipe =
        'if h.truth(' +
        e.expr(result.test) +
        '){' +
        state(result.consequent.argument) +
        '}else{OperationState::Stateless}';
    } else review(result);
    arms.push(labels.splice(0).join('|') + '=>' + recipe + ',');
  }
  if (labels.length) review(dispatch);
  return [
    'pub fn operation_state(h:&Heap,args:&[V])->Result<OperationState,V>{',
    e.slots(n),
    e.bind(n.params[0], 'arg(args,0)'),
    e.slots(n.body),
    e.statement(readKind),
    'Ok(match ' + e.expr(dispatch.discriminant) + '{',
    ...arms,
    '_=>OperationState::Stateless})}',
  ].join('\n');
}

function operationsCode(e) {
  const steps = routes(e, 'COMBAT_STEP_EXECUTION_ROUTES', 'src/core/compiler/combatProgram.ts');
  const conditions = routes(e, 'conditionOwners', dispatch);
  const domains = [...new Set([...steps, ...conditions].map(([, value]) => value))].filter(
    d => d !== 'sequence',
  );
  const domain = d => 'Domain::' + d[0].toUpperCase() + d.slice(1);
  const route = (pairs, result) =>
    pairs.map(([key, d]) => e.textValue(key) + '=>' + result(d) + ',').join('\n');

  // 直接绑定类方法。宿主注册的对象字面量和由实例字段覆盖的方法仍按原来的读写顺序执行。
  const step = [];
  const condition = [];
  for (const cls of e.info.classes.values()) {
    if (!cls.name.name.endsWith('Executor')) continue;
    const member = key => {
      const field = e.literal(key);
      if (cls.offsets.has(field)) return;
      const method = cls.instanceMethods.get(field);
      const f = e.info.functions.get(method);
      if (method && (method.kind !== 'method' || !f || f.local || f.captures.length)) return;
      return f ? f.rustName + '(h,V::U,o,args)' : 'Ok(V::U)';
    };
    const execute = member('execute');
    const prepare = member('prepare');
    const end = member('end');
    const evaluate = member('evaluate');
    if (execute && execute !== 'Ok(V::U)' && prepare && end) {
      step.push(`${cls.layout}=>match phase{
        Phase::Execute=>${execute},
        Phase::Reset=>${prepare},
        Phase::End=>${end},
        _=>unreachable!(),
      },`);
    }
    if (evaluate && evaluate !== 'Ok(V::U)') condition.push(`${cls.layout}=>${evaluate},`);
  }
  return `
    use crate::{battle::{action_step::Phase,actions::Domain},step_bridge::Handler};
    const _:()=assert!(Domain::COUNT==${domains.length});
    pub fn domain(key:V)->Domain {
      match key {${route(
        domains.map(d => [d, d]),
        domain,
      )} _=>Domain::Unknown}
    }
    pub fn domain_key(d:Domain)->V {
      match d {${domains.map(d => domain(d) + '=>' + e.textValue(d) + ',').join('\n')} Domain::Unknown=>V::U}
    }
    pub fn step_domain(kind:V)->Option<Domain> {
      match kind {${route(steps, d => (d === 'sequence' ? 'None' : 'Some(' + domain(d) + ')'))} _=>Some(Domain::Unknown)}
    }
    pub fn predicate_domain(kind:V)->Domain {
      match kind {${route(conditions, domain)} _=>Domain::Unknown}
    }
    pub fn run(h:&Heap,handler:Handler,phase:Phase,args:&[V])->R{
      let o=handler.receiver;
      match handler.layout {
        ${step.join('\n')}
        actions_ports::deferred_combat_action::LAYOUT=>operations::deferred(h,o,phase,args),
        _=>operations::invoke(h,o,phase,args)
      }
    }
    pub fn predicate(h:&Heap,handler:Handler,args:&[V])->R{
      let o=handler.receiver;
      match handler.layout {
        ${condition.join('\n')}
        _=>actions_ports::call::evaluate(h,o)?.invoke(h,o,args)
      }
    }`;
}

function buffPorts(e, ports) {
  const table = name => {
    const sym = e.info.globals.find(s => s.name === name);
    if (!sym) throw Error('Missing action Buff event reader ' + name);
    return e.read(sym);
  };
  const record = field => e.layouts.record([e.literal(field)]);
  return (
    ports.emit('action_buffs', {
      read: `parameters lifetimeOwner event payload attachBuffToCurrentSkill queryTargets targets
      finishByAction asChildBuff addCurrentBuffChild addAbilityChildBuff count blackboard active
      isEntityAvailable applyScoped apply source buffs reference references resolveEventTarget
      areaInteraction kind passTargetGroupsToBuff delayedTriggerInputKey inheritSourceSkillCastInfo isExtra iconDurationSource
      buffId keywordEnhancements blackboardAssignments stringBlackboardAssignments copiedBlackboardAssignments
      targetContext runtimeState groups actionInputTargets blackboardKey triggerBuffIds operation value
      shields attributeSource getAttributeValue ownerId sourceId sourceActionId definitionOwnerId
      actionOwnerAbilityEntity instanceId resolveAbilityEntityTimedMarkerSource markerId skillCastInfo`,
      call: 'getValue getValueCalculation getArtsIntensityFactor apply applyScoped targets snapshot getString resolveBuffDefinition resolveEventTarget resolveTarget',
      write: 'active',
      keys: `definition currentCastSkill source applyBuff name RangeError spatialPoint queryTargets
      blackboardValues blackboardArtsIntensityFactors blackboardValueCalculations buffId definitionOwnerId
      inheritedTargetGroups partTransferInfo producedBy sourceId sourceActionId keywordEnhancements rate
      getSourceAttributeValue sourceAttributeOwnerId skillCastInfo isExtra iconDurationSourceTargetId
      attribute buffSource caster actionOwnerAbilityEntity actionOwnerTimedMarker`,
      records: {
        groups: 'groups',
        initial: 'blackboardKey',
        enhancement: 'triggerBuffIds operation targetKey initialValue value',
        producer: 'ownerId actionId',
      },
      classes: {
        BuffOperationExecutor: {
          source: buffSource,
          slots: 'dependencies',
        },
        ActionBlackboard: {},
        TargetContextOperationExecutor: {},
      },
      functions:
        'firstRuntimeEntityTarget runtimeTargetEntityId requireOperationState logicalAbilityEntityRuntimeId resolveOperationPartTransferInfo operationProducer',
    }) +
    `mod action_buff_definitions {
    use super::*;
    pub const OWNER:u16=${record('ownerId')};
    pub const SOURCE:u16=${record('kind')};
    #[inline] pub fn physical_event(h:&Heap)->V{${table('physicalAbilityEvent')}}
    #[inline] pub fn skill_event(h:&Heap)->V{${table('skillAbilityEvent')}}
  }`
  );
}

// 把连续的 step.kind 判断编译成一次 match。分支内的数据与属性仍在动作真正执行时读取。
export function operationSwitch(e, f, native, fallback) {
  const n = f.node;
  if (
    f.local ||
    f.visitor ||
    f.captures.length ||
    n.static ||
    n.params.map(p => p.name).join(' ') !== 'step context data'
  ) {
    e.fail(n, 'Review operation executor signature');
  }
  function keys(test) {
    if (test.type === 'LogicalExpression' && test.operator === '||') {
      const left = keys(test.left),
        right = keys(test.right);
      return left.length && right.length ? [...left, ...right] : [];
    }
    if (
      test.type === 'BinaryExpression' &&
      test.operator === '===' &&
      test.left?.object?.name === 'step' &&
      test.left.property?.name === 'kind' &&
      test.right.type === 'StringLiteral'
    )
      return [test.right.value];
    return [];
  }
  const cases = [];
  const seen = new Set();
  const remaining = [...n.body.body];
  while (remaining[0]?.type === 'IfStatement') {
    const branch = remaining[0];
    const list = keys(branch.test);
    if (!list.length) break;
    if (
      branch.alternate ||
      branch.consequent.type !== 'BlockStatement' ||
      list.some(k => seen.has(k))
    )
      e.fail(branch, 'Review operation alternatives');
    const code = native[list[0]];
    if (list.some(k => native[k] !== code)) e.fail(branch, 'Review shared operation');
    for (const key of list) seen.add(key);
    cases.push(
      list.map(k => e.textValue(k)).join('|') +
        '=>' +
        (code ? 'return ' + code : e.statement(branch.consequent)) +
        ',',
    );
    remaining.shift();
  }
  if (Object.keys(native).some(k => !seen.has(k)) || !remaining.length)
    e.fail(n, 'Review native operation names');
  if (
    fallback &&
    (remaining[0].test?.left?.name !== 'context' ||
      remaining[1]?.type !== 'ForOfStatement' ||
      remaining[1].right.property?.name !== 'items' ||
      remaining.length !== 3)
  )
    e.fail(n, 'Review readSkillSettingData fallback');
  const step = e.expr(n.params[0]);
  return [
    e.slots(n),
    ...n.params.map((p, i) => e.bind(p, `arg(args,${i})`)),
    e.slots(n.body),
    `match ${e.layouts.reader(e.literal('kind'))}(h,${step})?{${cases.join('\n')}_=>{}}`,
    ...(fallback ? ['return ' + fallback + ';'] : remaining.map(s => e.statement(s))),
  ].join('\n');
}

export function hasActionGraph(classes) {
  return [
    'ActionGraphExecution',
    'SequenceGraphHost',
    'OperationStep',
    'ProjectileLaunchStep',
    'CombatActionSequenceRuntime',
    'ActionBlackboardOperationExecutor',
    'ActionBlackboard',
    'DeferredCombatAction',
  ].every(name => classes.has(name));
}

/** 原生节点和确实需要外部回调的节点共用一张绑定表。 */
export class Actions {
  constructor(emitter) {
    this.emitter = emitter;
    this.ports = new NativePorts(emitter);
    this.classes = new Set([...emitter.info.classes.values()].map(c => c.name.name));
    this.enabled = hasActionGraph(this.classes);
    const buff = [...emitter.info.classes.values()].find(
      c => c.name.name === 'BuffOperationExecutor',
    );
    this.buff =
      !!buff &&
      this.classes.has('TargetContextOperationExecutor') &&
      this.classes.has('CombatRuntimeAssembly') &&
      this.classes.has('RuntimeTargetContext') &&
      this.classes.has('LogicalAbilityEntityRuntime');
    this.auraTargets = buff?.fields
      .find(m => m.key.name === 'aura')
      ?.value?.properties?.find(p => p.key.name === 'targets')?.value;
    this.bound = new Set();
  }

  method(f) {
    if (!this.enabled) return;
    const e = this.emitter;
    const cls = f.parentClass?.name.name;
    const check = ok => {
      if (!ok) e.fail(f.node, 'Review native binding ' + cls + '.' + f.name);
    };
    if (
      f.node.type === 'FunctionDeclaration' &&
      f.name === 'inheritCombatOperationContext' &&
      f.source === 'src/core/combat/actions/inheritCombatOperationContext.ts'
    ) {
      check(!f.captures.length && f.node.params.map(p => p.name).join(' ') === 'parent overrides');
      const fields = f.node.body.body[0]?.argument?.properties;
      check(
        fields?.map(p => p.key?.name ?? p.argument?.name).join(' ') ===
          'parent skillCastInfo partTransferInfo overrides',
      );
      this.bound.add(f.name);
      return 'actions::setup::inherit(h,arg(args,0),arg(args,1))';
    }
    if (
      f.node.type === 'FunctionDeclaration' &&
      f.name === 'bindMacroParameters' &&
      f.source === source
    ) {
      check(
        f.outer === e.info.top &&
          !f.captures.length &&
          f.node.params.length === 1 &&
          f.node.params[0].name === 'args',
      );
      this.bound.add(f.name);
      return 'actions::macro_parameters(h,arg(args,0))';
    }
    if (
      f.node.type === 'FunctionDeclaration' &&
      f.source === 'src/core/combat/actions/operationStepData.ts' &&
      f.name === 'createOperationData'
    ) {
      this.operationState = operationStateCode(e, f);
      this.bound.add(f.name);
      return 'actions::fresh_data(h,arg(args,0))';
    }
    if (
      f.node.type === 'FunctionDeclaration' &&
      f.source === dispatch &&
      f.name === 'bindCombatOperations'
    ) {
      check(
        f.outer === e.info.top &&
          !f.captures.length &&
          f.node.params.length === 1 &&
          f.node.params[0].name === 'handlers',
      );
      const entries = f.node.body.body.at(-1)?.argument?.properties;
      check(entries?.map(p => p.key.name).join(' ') === 'prepare execute end evaluate');
      for (const p of entries.slice(0, 3)) {
        const method = p.value.body.callee;
        check(
          method.property.name === p.key.name &&
            method.object.object.name === 'actions' &&
            method.object.property.object.name === 'COMBAT_STEP_EXECUTION_ROUTES' &&
            method.object.property.property.property.name === 'kind' &&
            p.value.body.arguments.map(a => a.name).join(' ') === 'step context data',
        );
      }
      this.bound.add(f.name);
      return 'operations::bind(h,arg(args,0))';
    }
    if (this.buff && f.node === this.auraTargets) {
      check(
        !f.captures.length &&
          !f.local &&
          !f.visitor &&
          f.node.params.map(p => p.name).join(' ') === 'parameters context opening',
      );
      this.bound.add('buff.aura');
      return 'action_buffs::aura_targets(h,s,arg(args,0),arg(args,1),arg(args,2))';
    }
    if (!['ClassMethod', 'ClassPrivateMethod'].includes(f.node.type)) return;
    if (Object.hasOwn(hostMethods, cls) && Object.hasOwn(hostMethods[cls], f.name)) {
      const [params, method] = hostMethods[cls][f.name];
      check(
        !f.node.static &&
          !f.captures.length &&
          !f.local &&
          f.source === (cls === 'ActionGraphExecution' ? source : sequence),
      );
      check(f.node.params.map(p => p.name ?? p.left?.name).join(' ') === params);
      check(
        (f.node.type === 'ClassPrivateMethod') ===
          ['child', 'identity', 'evaluation'].includes(f.name),
      );
      this.bound.add(cls + '.' + f.name);
      return method === 'init_host'
        ? traceBinding(e, f.node, check)
        : `actions::setup::${method}(h,s,args)`;
    }
    if (this.buff && cls === 'BuffOperationExecutor' && f.source === buffSource) {
      if (f.name === 'createBuffRequest') {
        this.bound.add('buff.createBuffRequest');
        check(
          !f.captures.length &&
            f.node.params.map(p => p.name).join(' ') === 'parameters entry context source',
        );
        const fields = f.node.body.body.at(-1)?.argument?.properties;
        check(
          fields
            ?.filter(p => p.type === 'ObjectProperty')
            .map(p => p.key.name)
            .join(' ') ===
            'buffId partTransferInfo producedBy sourceId definitionOwnerId blackboardValues',
        );
        return 'action_buffs::request(h,s,arg(args,0),arg(args,1),arg(args,2),arg(args,3))';
      }
      if (f.name === 'execute') {
        this.bound.add('buff.execute');
        return operationSwitch(e, f, {
          applyBuff: 'action_buffs::apply(h,s,arg(args,0),arg(args,1),arg(args,2))',
        });
      }
      if (f.name === 'resolveCreationSource' || f.name === 'resolveContextTarget') {
        const source = f.name === 'resolveCreationSource';
        check(
          !f.captures.length &&
            f.node.params.map(p => p.name).join(' ') === (source ? 'parameters context' : 'target'),
        );
        this.bound.add('buff.' + f.name);
        return source
          ? 'action_buffs::source(h,s,arg(args,0),arg(args,1))'
          : 'action_buffs::target(h,s,arg(args,0))';
      }
    }
    if (cls === 'OperationStep' && f.source === sequence && Object.hasOwn(operations, f.name)) {
      check(!f.node.static && !f.captures.length && !f.node.params.length);
      this.bound.add('operation.' + f.name);
      return `actions::operation_step(h,s,crate::battle::action_step::Phase::${operations[f.name]})`;
    }
    if (f.source !== source || cls !== 'ActionGraphExecution' || !Object.hasOwn(methods, f.name))
      return;
    const [signature, call] = methods[f.name];
    check(!f.node.static && !f.captures.length && !this.bound.has(f.name));
    check(f.node.params.map(parameter).join(' ') === signature);
    check((f.name === 'bind' || f.name === 'run') === (f.node.type === 'ClassPrivateMethod'));
    this.bound.add(f.name);
    if (call) return 'actions::' + call;

    // 先按原顺序解析图定义和宏参数。主循环及构造器只读 #bindings，均不取 #bind 返回值。
    // 未接管的节点仍走原工厂；有追踪器的图完整保留原来每阶段的 trace 包装。
    const n = f.node;
    const statements = n.body.body;
    const lookup = statements[0]?.declarations?.[0];
    const action = statements[1]?.declarations?.[0];
    check(
      lookup?.id?.type === 'ObjectPattern' &&
        lookup.id.properties.map(p => p.key.name).join(' ') === 'action next' &&
        lookup.init?.callee?.property?.name === 'get' &&
        action?.id?.name === 'action' &&
        action.init?.operator === '??',
    );
    const create = statements[2]?.declarations?.[0]?.init;
    const next = statements.at(-3)?.expression;
    const push = statements.at(-2)?.expression;
    const last = statements.at(-1);
    check(
      create?.type === 'CallExpression' &&
        create.callee.property?.id?.name === 'createBinding' &&
        create.callee.object.type === 'ThisExpression' &&
        create.arguments[1]?.name === 'action' &&
        next?.left?.property?.id?.name === 'next' &&
        next.right.name === 'next' &&
        push?.type === 'CallExpression' &&
        push.callee.property?.name === 'push' &&
        push.callee.object?.property?.id?.name === 'bindings' &&
        push.callee.object.object?.type === 'ThisExpression' &&
        push.arguments.length === 1 &&
        last?.type === 'ReturnStatement' &&
        last.argument?.name === 'binding' &&
        e.info.names.get(last.argument) === e.info.names.get(push.arguments[0]),
    );
    check(!statements.some(s => s.type === 'FunctionDeclaration'));
    return [
      'let (resolved,next)=actions::definition(h,s,arg(args,0))?;',
      'if actions::bind(h,s,arg(args,0),resolved,arg(args,1),next)? {return Ok(V::U);}',
      e.slots(n),
      ...n.params.map((p, i) => e.bind(p, `arg(args,${i})`)),
      e.slots(n.body),
      e.bind(lookup.id.properties[1].value, 'next'),
      e.bind(action.id, 'resolved'),
      ...statements.slice(2, -2).map(s => e.statement(s)),
      `actions::attach(h,s,${e.expr(last.argument)},arg(args,1))`,
    ].join('\n');
  }

  emit() {
    if (!this.enabled) return '';
    const required = [
      ...Object.keys(methods),
      ...Object.entries(hostMethods).flatMap(([name, methods]) =>
        Object.keys(methods).map(method => name + '.' + method),
      ),
      'inheritCombatOperationContext',
      'bindCombatOperations',
      'createOperationData',
      'bindMacroParameters',
      ...(this.buff
        ? [
            'buff.execute',
            'buff.createBuffRequest',
            'buff.resolveCreationSource',
            'buff.resolveContextTarget',
            'buff.aura',
          ]
        : []),
      ...Object.keys(operations).map(name => 'operation.' + name),
    ];
    const missing = required.filter(name => !this.bound.has(name));
    if (missing.length) throw Error('Missing action graph bindings ' + missing.join(', '));
    const e = this.emitter;
    const stateless = e.info.globals.find(s => s.name === 'STATELESS_ACTION_DATA');
    if (!stateless) throw Error('Missing stateless action data');
    const records = {
      branch: 'kind activeBranch branches',
      body: 'kind body',
      once: 'kind executed body',
      animation: 'kind active remainingSeconds target body',
      jump: 'kind jump',
      scope: 'substitute identities',
      probe: 'kind parameters',
      context: 'kind key',
      targets: 'targets',
      repeat: 'kind repetition',
      channel: 'kind channeling',
      counter: 'count lastTriggerTime',
      handlers: 'prepare execute end evaluate',
      aura: 'kind active influences influenceCounts',
      influence: 'target buffs active enter exit',
      influences: 'target count',
      callbacks: 'enter exit',
    };
    const layouts = Object.entries(records).map(([name, fields]) => {
      const layout = e.layouts.record(fields.split(' ').map(s => e.literal(s)));
      return `pub const ${name.toUpperCase()}:u16=${layout};`;
    });
    const buff = this.classes.has('CombatBuff')
      ? 'super::buffs::source_handlers(h,operations,context)'
      : 'None';
    return (
      (this.buff ? buffPorts(e, this.ports) : '') +
      this.ports.emit('actions', {
        read: `blackboard action next substitute parameter nodes closed inline inlineOnly data kind parameters condition conditions executionPolicy
       callSite invocation body whenTrue whenFalse whenHit whenMiss alwaysNext options sequence
       executionTrace actionInputTargets revision state id nextGraphInvocationId identities evaluations nodeId
       skillCastInfo partTransferInfo queryTargets afterSet skillIds activation registrationIds registerAllowedNextSkills timer lastFindTime
       choice value activeBranch branches key nodeBindings arguments entry graph onEnd inputTarget executed
       delayedTriggerInputKey continuousIntervalSeconds jump jumped skipInitialTick destinationFrame
       requestTimelineJump durationSeconds blendOutSeconds executeOnNormalEndOnly active remainingSeconds target
       nativeChanneling nativeTickInterval nativeTickIntervalV2 nativeExecuteInterval executeEachFrame
       catchUpMissedTicks triggerIntervalSeconds maxCountPerTarget targetTriggerIntervalSeconds
       intervalSeconds totalTickCount totalDurationSeconds timerSeconds scanCount checkFrame frame
       repetition channeling targets channelingCountTarget count lastTriggerTime
       aura influences influenceCounts onEnter onExit enter exit buffs maxInfluenceCountPerTarget`,
        write:
          'closed resultMode body activeBranch executed jumped skipInitialTick active remainingSeconds target timerSeconds scanCount checkFrame inputTarget enter exit count nextGraphInvocationId evaluations registrationIds timer lastFindTime',
        call: 'canExecuteAction stepReached prepare execute end evaluate conditionEvaluated activeChanged targets apply finish queryTargets finishAllowedNextSkills reachSkillOperableBoundary',
        keys: `actionGraph graph entry callSite parameter execute evaluate prepare end graphAura stateless anyCondition checkCondition invertNextResult graphGuard conditional ifElse switch
       physicsCast graphBranch once graphOnce afterInstant forEachContextTarget graphTargets jumpTimeline graphJump
       playAnimation graphAnimation callMacro callResource graphMacro setHealthFloor findTargets
       dealDamage key context pending $sequence repeatEachTick channeling repeat spatialPoint listenForTagQuery listenForCombatEvents showComboRingQte aura
       started ticking ended currentTarget actionInputTargets event skillCastInfo partTransferInfo
       checkActionResult conditionNode owner source inputTarget modifierContext continuousTargetQuery allowedNextSkills
       markCurrentSkillCanDash markCurrentSkillCanInterrupt reachSkillOperableBoundary launchProjectile`,
        records: {
          graphState: 'revision entry invocation callSite closed nodes',
          activation: 'registrationIds',
          boundary: 'kind activation',
          continuous: 'kind timer lastFindTime inputTarget',
        },
        classes: {
          ActionGraphExecution: {
            source,
            slots: '#next #idleAfterTick #bindings #evaluations host runtimeState program macro',
            methods: '#bind #child #identity',
          },
          SequenceGraphHost: {
            source: sequence,
            slots: 'runtime context trace observeCondition',
            methods: 'withTarget withSavedInput targets selectTargets',
          },
          CombatActionSequenceRuntime: {
            source: sequence,
            slots:
              'operations hooks sequenceHostState context #host semanticEvents ownerOperatorId',
            methods: 'createSequence',
          },
          ProjectileLaunchStep: { source: sequence, construct: true, methods: 'tryExecute' },
          OperationStep: { source: sequence, slots: 'step operationContext runtime #data' },
          DeferredCombatAction: { source: dispatch, slots: '#handler create' },
        },
        functions:
          'deriveAnonymousDamageStepKey bindMacroParameters createTimelineJumpState sameRuntimeTarget includesRuntimeTarget runtimeTargetEntityId createRepeatedActionState createChannelingActionState endChanneling resetRepeatedAction createActionSequenceHostState resolveDirectActionTargets singleTargetList',
      }) +
      `#[path="../aot/native/adapters/operations.rs"] mod operations;
     mod action_definitions {
       use super::*;
       ${layouts.join('\n')}
       ${graphConstructors(e)}
       #[inline] pub fn stateless(h:&Heap)->V { ${e.read(stateless)} }
       #[inline] pub fn source_handlers(h:&Heap,operations:V,context:V)->Option<Result<(V,V),V>> { ${buff} }
       use crate::step_bridge::programs::{InitialData, OperationState};
       ${this.operationState}
       ${operationsCode(e)}
     }`
    );
  }
}
