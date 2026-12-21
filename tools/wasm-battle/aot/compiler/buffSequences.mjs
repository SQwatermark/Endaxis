import { NativePorts } from './ports.mjs';
import { snake } from './symbols.mjs';
import traverseModule from '@babel/traverse';

const source = 'src/core/combat/buffs/buffLifecycleSequenceRuntime.ts';
const eventContext = 'src/core/combat/events/abilityEventResponseContext.ts';
const phases = ['executeInstant', 'tryExecute', 'tick', 'end', 'reset'];
const traverse = traverseModule.default ?? traverseModule;

// 这些 WeakMap 都以当前 Buff 为唯一键。引用直接保存在实例上，随实例回收和重建。
// 每处访问均核实用途；遇到遍历、外传或使用 set/delete 的返回值须复核。
function bindSequenceSlots(e, owner) {
  const names = {
    runtimes: 'Runtime',
    ignitePartTransfers: 'PartTransfer',
    eventRegistrations: 'Registrations',
    affixBindings: 'Affixes',
    activeEnableSequences: 'Enabled',
    triggerSequences: 'Triggered',
  };
  const slots = new Map();
  const replacements = (e.nativeExpressions ??= new Map());
  for (const s of owner.node.body.body) {
    const d = s.declarations?.[0];
    if (!d || !Object.hasOwn(names, d.id.name)) continue;
    if (
      d.init?.type !== 'NewExpression' ||
      d.init.callee.name !== 'WeakMap' ||
      d.init.arguments.length
    )
      e.fail(d, 'Review Buff sequence storage');
    slots.set(e.sym(d.id), names[d.id.name]);
    replacements.set(d.init, () => 'V::U');
  }
  if (slots.size !== Object.keys(names).length) e.fail(owner.node, 'Missing Buff sequence indexes');
  let factory = false;
  let preparedTrigger = false;
  traverse(owner.node, {
    noScope: true,
    ObjectProperty({ node }) {
      if (node.key.name !== 'trigger' || node.value.type !== 'ArrowFunctionExpression') return;
      const statements = node.value.body.body;
      const read = statements?.[0]?.declarations?.[0]?.init;
      const call = statements?.[2]?.expression;
      if (
        preparedTrigger ||
        statements?.length !== 3 ||
        node.value.params[0]?.name !== 'buff' ||
        read?.callee?.object?.name !== 'triggerSequences' ||
        read.callee.property.name !== 'get' ||
        statements[1]?.test?.left?.name !== 'sequence' ||
        statements[1]?.consequent?.type !== 'ThrowStatement' ||
        call?.callee?.object?.name !== 'sequence' ||
        call.callee.property?.name !== 'executeInstant' ||
        call.arguments.length
      )
        e.fail(node, 'Review prepared Buff trigger');
      preparedTrigger = true;
    },
    NewExpression({ node }) {
      if (node.callee.name !== 'CompositeBuffDuringEnableAction') return;
      const entries = node.arguments[0]?.elements;
      const actions = entries?.map(p => {
        const choice = p.argument;
        if (choice?.consequent?.elements?.length !== 0 || choice?.alternate?.elements?.length !== 1)
          return '';
        return choice.alternate.elements[0].callee?.name;
      });
      if (
        factory ||
        actions?.join(' ') !==
          'createEnableSequenceTicker BuffScheduledSequenceAction BuffSkillSlotReplacementAction'
      )
        e.fail(node, 'Review Buff active action order');
      factory = true;
    },
    Identifier(path) {
      const key = slots.get(e.info.names.get(path.node));
      if (!key || path.parent.type === 'VariableDeclarator') return;
      const member = path.parent;
      const caller = path.parentPath.parentPath;
      const call = caller.node;
      const method = member.property?.name;
      if (
        member.type !== 'MemberExpression' ||
        member.computed ||
        member.object !== path.node ||
        call.type !== 'CallExpression' ||
        call.callee !== member ||
        !['get', 'has', 'set', 'delete'].includes(method) ||
        call.arguments[0]?.name !== 'buff' ||
        call.arguments.length !== (method === 'set' ? 2 : 1) ||
        (['set', 'delete'].includes(method) && caller.parent.type !== 'ExpressionStatement')
      )
        e.fail(call, 'Review Buff sequence slot access');
      replacements.set(call, () => {
        const slot = 'buff_operations::Slot::' + key;
        const buff = e.expr(call.arguments[0]);
        if (method === 'get') return `${slot}.get(h,${buff})`;
        if (method === 'has') return `V::bool(${slot}.get(h,${buff})!=V::U)`;
        return `${slot}.put(h,${buff},${method === 'set' ? e.expr(call.arguments[1]) : 'V::U'})?`;
      });
    },
  });
  if (!factory || !preparedTrigger) e.fail(owner.node, 'Missing Buff active action assembly');
  // 已经没有闭包捕获这些局部变量，不必在每次绑定定义时保留六个装箱槽。
  for (const sym of slots.keys()) sym.boxed = false;
  for (const node of [owner.node, owner.node.body]) {
    const locals = e.info.hoist.get(node);
    if (locals)
      e.info.hoist.set(
        node,
        locals.filter(sym => !slots.has(sym)),
      );
  }
  for (const f of e.info.functions.values()) {
    if (f.node.start > owner.node.start && f.node.end <= owner.node.end)
      f.captures = f.captures.filter(sym => !slots.has(sym));
  }
}

// 每一组序列仅有一个执行类型，遍历时直接调用该类型对应的方法。
function sequenceGroup(e, f) {
  const n = f.node;
  const body = n.body.body;
  if (n.kind === 'constructor') {
    const [guard, list, states] = body;
    const assignments = [list, states].map(s => s?.expression?.left?.property);
    if (
      n.params.map(p => p.name ?? p.left.name).join(' ') !== 'runtime definitions context saved' ||
      body.length !== 3 ||
      guard.type !== 'IfStatement' ||
      assignments[0]?.id?.name !== 'sequences' ||
      assignments[1]?.name !== 'runtimeState' ||
      list.expression.right?.arguments?.[0]?.body?.callee?.property?.name !== 'createSequence' ||
      states.expression.right?.arguments?.[0]?.body?.property?.name !== 'runtimeState'
    )
      e.fail(n, 'Review Buff sequence construction');
    return [
      e.slots(n),
      ...n.params.map((p, i) => e.bind(p, `arg(args,${i})`)),
      e.fields(f.parentClass),
      e.statement(guard),
      `buff_operations::bind_sequences(h,s,${n.params.map(p => e.read(e.sym(p.left ?? p))).join(',')})`,
    ].join('\n');
  }
  if (!phases.includes(f.name)) return;
  const loop = body[0];
  const call = loop.body?.expression;
  if (
    body.length !== 1 ||
    loop.type !== 'ForOfStatement' ||
    loop.right.property?.id?.name !== 'sequences' ||
    call?.callee?.property?.name !== f.name ||
    call.callee.object?.name !== 'sequence' ||
    call.arguments.length !== n.params.length ||
    call.arguments.some((v, i) => v.name !== n.params[i].name)
  )
    e.fail(n, 'Review Buff sequence phase ' + f.name);
  const args = f.name === 'tick' ? '&[arg(args,0)]' : '&[]';
  return `buff_operations::apply_sequences(h,s,buff_operations_ports::action_graph_execution::${snake(f.name)},${args})`;
}

// 瞬时动作仍有可恢复的图进度。只将这次调用的图列表留在 Rust 栈上；
// 生命周期上下文沿用 TS 的继承规则，先登记所有进度，再同步执行。
function instantSequence(e, f) {
  const n = f.node;
  const body = n.body.body;
  const [definition, guard, runtime, states, item, publish, execute] = body;
  const sequence = item?.declarations?.[0]?.init;
  const override = sequence?.arguments?.[2];
  const read = sequence?.arguments?.[3];
  if (
    f.local ||
    f.visitor ||
    body.length !== 7 ||
    n.params.map(p => p.name).join(' ') !== 'key buff inputTargetId buffFinishContext' ||
    definition?.declarations?.[0]?.init?.object?.name !== 'sequences' ||
    guard.type !== 'IfStatement' ||
    runtime.declarations?.[0]?.init?.callee?.name !== 'runtimeFor' ||
    states.declarations?.[0]?.init?.property?.name !== 'instantSequences' ||
    sequence?.callee?.name !== 'BuffActionSequences' ||
    sequence.arguments.length !== 4 ||
    override.callee.name !== 'inheritCombatOperationContext' ||
    override.arguments[1].type !== 'ObjectExpression' ||
    read.callee.object?.name !== 'states' ||
    read.callee.property?.name !== 'get' ||
    read.arguments[0]?.name !== 'key' ||
    publish.expression?.callee?.object?.name !== 'states' ||
    publish.expression.callee.property?.name !== 'set' ||
    publish.expression.arguments[0]?.name !== 'key' ||
    publish.expression.arguments[1]?.property?.name !== 'runtimeState' ||
    execute.expression?.callee?.object?.name !== 'sequence' ||
    execute.expression.callee.property?.name !== 'executeInstant'
  )
    e.fail(n, 'Review instant Buff sequence ownership');
  const overrides = override.arguments[1];
  const patch = e.nativeExpressions;
  patch.set(
    overrides,
    () =>
      `{let overrides=h.object(&[]);${overrides.properties.map(p => property(e, 'overrides', p)).join('\n')}overrides}`,
  );
  return [
    ...f.captures.map((sym, i) => `let ${sym.rustName}=h.capture(_closure,${i});`),
    e.slots(n),
    ...n.params.map((p, i) => e.bind(p, `arg(args,${i})`)),
    e.slots(n.body),
    ...body.slice(0, 4).map(s => e.statement(s)),
    `buff_operations::execute_lifecycle(h,${e.expr(read.callee.object)},arg(args,0),${sequence.arguments
      .slice(0, 3)
      .map(arg => e.expr(arg))
      .join(',')})`,
  ].join('\n');
}

function eventListener(e, f) {
  const body = f.node.body.body;
  const call = body[1]?.expression;
  const execute = call?.arguments?.[3]?.body;
  if (
    f.local ||
    f.visitor ||
    body.length !== 2 ||
    body[0].test?.object?.name !== 'buff' ||
    body[0].test?.property?.name !== 'isFinished' ||
    body[0].consequent?.type !== 'ReturnStatement' ||
    call?.callee?.name !== 'withAbilityEventResponseContext' ||
    call.arguments
      .slice(0, 3)
      .map(p => p.name)
      .join(' ') !== 'context published actionContext' ||
    execute?.callee?.object?.name !== 'sequence' ||
    execute.callee.property?.name !== 'executeInstant' ||
    execute.arguments.length
  )
    e.fail(f.node, 'Review Buff response context');
  const capture = name => {
    const index = f.captures.findIndex(sym => sym.name === name);
    if (index < 0) e.fail(f.node, 'Missing Buff response capture ' + name);
    const item = `h.capture(_closure,${index})`;
    return f.captures[index].boxed ? `h.unbox(${item})` : item;
  };
  return `buff_operations::respond(h,${capture('buff')},${capture('context')},${capture('sequence')},arg(args,0),arg(args,1))`;
}

// 只有一个稳定捕获的回调将该值保存在接收者槽中。函数体仍由 TS 直接生成。
function callback(e, node) {
  const f = e.info.functions.get(node);
  if (node.type !== 'ArrowFunctionExpression' || f.receiver || f.captures.length !== 1)
    return e.closure(node);
  f.local = true;
  return `h.function(|h,_,owner,args|${f.rustName}(h,&[owner],V::U,args),&[],${f.captures[0].rustName})`;
}

function property(e, target, p) {
  if (p.type === 'SpreadElement') {
    const n = p.argument;
    // 直接写入可选的一组普通字段。外部对象仍按原顺序枚举，保留 getter 和覆盖语义。
    const fields = arm =>
      arm.type === 'ObjectExpression' && arm.properties.every(p => p.type === 'ObjectProperty');
    if (n.type === 'ConditionalExpression' && fields(n.consequent) && fields(n.alternate)) {
      const branch = arm => arm.properties.map(field => property(e, target, field)).join('\n');
      return `if h.truth(${e.expr(n.test)}) {${branch(n.consequent)}} else {${branch(n.alternate)}}`;
    }
    return `h.spread(${target},${e.expr(n)})?;`;
  }
  const key = e.key(p.key, p.computed);
  if (p.type === 'ObjectMethod') return `h.method(${target},${key},${e.closure(p)},"${p.kind}");`;
  const value = p.value.type === 'ArrowFunctionExpression' ? callback(e, p.value) : e.expr(p.value);
  return `h.define(${target},${key},${value});`;
}

function operations(e, ast) {
  const names = ast.properties.map(p => p.key?.name).join(' ');
  if (names !== 'comboWindows frame ownerTagQuery aura queryTargets execute evaluate prepare end')
    e.fail(ast, 'Review Buff operation ports');
  return ast.properties
    .map(p => {
      const name = p.key.name;
      const key = e.literal(name);
      const value = p.value;
      if (name === 'comboWindows' || name === 'frame') {
        if (value.object?.name !== 'bound' || value.property?.name !== name)
          e.fail(value, 'Review initial Buff executor');
        return `h.define(proxy,${key},h.get(initial,${key})?);`;
      }
      if (['execute', 'evaluate', 'prepare', 'end'].includes(name)) {
        const call = value.body;
        if (
          value.type !== 'ArrowFunctionExpression' ||
          call?.callee?.property?.name !== name ||
          call.callee.object?.callee?.name !== 'operationsFor' ||
          call.callee.object.arguments[0]?.name !== 'callback' ||
          !!call.optional !== ['prepare', 'end'].includes(name) ||
          call.arguments.length !== value.params.length ||
          call.arguments.some((arg, i) => arg.name !== value.params[i].name)
        )
          e.fail(value, 'Review Buff operation forwarding ' + name);
        return `h.define(proxy,${key},h.function(buff_operations::${name},&[],proxy));`;
      }
      if (name === 'aura') {
        return `{
        let aura=h.object(&[]);
        ${value.properties.map(item => property(e, 'aura', item)).join('\n')}
        h.define(proxy,${key},aura);
      }`;
      }
      return property(e, 'proxy', p);
    })
    .join('\n');
}

/** 复用宿主装配、SkillAffix 和切面恢复的原始逻辑。替换来源闭包和操作转发。
 * 从实例直接读取已装配的动作宿主，缓存命中无需分配可变捕获槽。
 */
function runtimeFor(e, f) {
  const n = f.node;
  const body = n.body.body;
  const ids = body.map(s => s.declarations?.[0]?.id?.name ?? s.type);
  if (
    f.local ||
    f.visitor ||
    n.params.map(p => p.name).join(' ') !== 'buff restoredHost' ||
    ids.slice(0, 10).join(' ') !==
      'runtime IfStatement ExpressionStatement actionOwner context source cast bound operationsFor ExpressionStatement'
  )
    e.fail(n, 'Review Buff action host construction');
  const [cached, guard, , , context, sourceId, cast, bound, operationsFor, assignment] = body;
  const lookup = cached.declarations[0].init;
  const resolver = bound.declarations[0].init;
  const runtime = assignment.expression;
  const active = runtime.right;
  if (
    lookup.callee?.property?.name !== 'get' ||
    lookup.callee.object.name !== 'runtimes' ||
    lookup.arguments[0]?.name !== 'buff' ||
    guard.consequent?.argument?.name !== 'runtime' ||
    resolver.callee?.name !== 'resolveOperations' ||
    resolver.arguments.map(p => p.name).join(' ') !== 'buff source cast' ||
    sourceId.declarations[0].init.property?.name !== 'sourceId' ||
    cast.declarations[0].init.property?.name !== 'skillCastInfo' ||
    runtime.left?.name !== 'runtime' ||
    active?.callee?.name !== 'CombatActionSequenceRuntime' ||
    active.arguments.length !== 6
  )
    e.fail(n, 'Review Buff executor and cache ownership');

  const replaced = new Set([sourceId, cast, bound].map(s => e.sym(s.declarations[0].id)));
  const locals = (e.info.hoist.get(n.body) ?? []).filter(sym => !replaced.has(sym));
  const ctx = context.declarations[0];
  const object = ctx.init.properties.map(p => property(e, 'context', p)).join('\n');
  return [
    `let cached=buff_operations::Slot::Runtime.get(h,arg(args,0));
     if cached!=V::U {return Ok(cached);}`,
    ...f.captures.map((sym, i) => `let ${sym.rustName}=h.capture(_closure,${i});`),
    e.slots(n),
    ...n.params.map((p, i) => e.bind(p, `arg(args,${i})`)),
    ...locals.map(sym => `let ${sym.rustName}=h.boxed(V::U);`),
    e.statement(body[2]),
    e.statement(body[3]),
    `let context=h.object(&[]);\n${object}`,
    e.bind(ctx.id, 'context'),
    `let (proxy,initial)=buff_operations::new(h,arg(args,0),${e.expr(resolver.callee)})?;`,
    e.bind(
      operationsFor.declarations[0].id,
      'h.function(buff_operations::operations_for,&[],proxy)',
    ),
    operations(e, active.arguments[0]),
    e.bind(
      runtime.left,
      `h.construct(${e.expr(active.callee)},&[proxy,${active.arguments
        .slice(1)
        .map(a => e.expr(a))
        .join(',')}])?`,
    ),
    ...body.slice(10).map(s => e.statement(s)),
    'Ok(V::U)',
  ].join('\n');
}

export class BuffSequences {
  constructor(emitter) {
    this.emitter = emitter;
    this.ports = new NativePorts(emitter);
    this.enabled = [...emitter.info.functions.values()].find(
      f => f.name === 'attachBuffLifecycleSequences',
    );
    if (this.enabled) bindSequenceSlots(emitter, this.enabled);
  }

  method(f) {
    if (!this.enabled) return;
    if (
      f.source === eventContext &&
      f.name === 'withAbilityEventResponseContext' &&
      f.outer === this.emitter.info.top
    ) {
      if (f.node.params.map(p => p.name).join(' ') !== 'context event targets execute')
        this.emitter.fail(f.node, 'Review ability event response');
      this.context = true;
      return 'buff_operations::with_response(h,arg(args,0),arg(args,1),arg(args,2),||h.call(arg(args,3),V::U,&[]))';
    }
    if (f.source !== source) return;
    if (f.name === 'tick') {
      const params = f.node.params.map(p => p.name).join(' ');
      const check = valid => {
        if (!valid) this.emitter.fail(f.node, 'Review Buff active tick');
      };
      if (f.outer.name === 'createEnableSequenceTicker') {
        check(
          params === 'deltaTime buff' &&
            f.node.body.callee?.property?.name === 'tick' &&
            f.node.body.callee.object?.callee?.object?.name === 'activeEnableSequences',
        );
        return 'buff_operations::tick_enabled(h,arg(args,1),arg(args,0))';
      }
      if (f.node.type === 'ClassMethod') {
        switch (f.parentClass.name.name) {
          case 'BuffScheduledSequenceAction':
            check(params === 'deltaTime' && f.node.body.body.length === 3);
            return 'buff_operations::tick_scheduled(h,s,arg(args,0))';
          case 'CompositeBuffDuringEnableAction':
            check(
              params === 'deltaTime buff' &&
                f.node.body.body.length === 1 &&
                f.node.body.body[0].body?.expression?.callee?.property?.name === 'tick',
            );
            return 'buff_operations::tick_composite(h,arg(args,1),arg(args,0))';
          case 'BuffSkillSlotReplacementAction':
            check(!params && !f.node.body.body.length);
            return 'Ok(V::U)';
        }
      }
    }
    if (f.node.type === 'ClassMethod' && f.parentClass.name.name === 'BuffActionSequences')
      return sequenceGroup(this.emitter, f);
    if (
      f.outer.name === 'registerEventResponses' &&
      f.outer.outer?.name === 'attachBuffLifecycleSequences' &&
      f.node.type === 'ArrowFunctionExpression' &&
      f.node.params.map(p => p.name).join(' ') === 'published actionContext'
    ) {
      this.listener = true;
      return eventListener(this.emitter, f);
    }
    if (f.outer.name === 'attachBuffLifecycleSequences' && f.name === 'runtimeFor') {
      this.runtime = true;
      return runtimeFor(this.emitter, f);
    }
    if (f.outer.name === 'attachBuffLifecycleSequences' && f.name === 'execute') {
      this.instant = true;
      return instantSequence(this.emitter, f);
    }
  }

  emit() {
    if (!this.runtime || !this.context || !this.listener || !this.instant)
      throw Error('Missing Buff lifecycle executor or listener binding');
    return this.ports.emit('buff_operations', {
      read: 'actionSourceId skillCastInfo event buffFinishContext targetContext actionInputTargets inputTarget triggerTarget passedFrames actions',
      write: 'event buffFinishContext targetContext actionInputTargets passedFrames',
      call: 'execute prepare end evaluate tick trigger',
      classes: {
        CompositeBuffDuringEnableAction: { slots: 'actions' },
        BuffScheduledSequenceAction: { slots: '#timeline #state' },
        TimelineActionProcessor: { methods: 'isComplete tick' },
        RuntimeTargetContext: { construct: true },
        ActionGraphExecution: { slots: 'runtimeState', methods: phases },
        BuffActionSequences: { slots: '#sequences runtimeState' },
        CombatActionSequenceRuntime: { methods: 'createSequence' },
      },
    });
  }
}
