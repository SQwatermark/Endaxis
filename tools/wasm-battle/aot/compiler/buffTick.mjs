import { NativePorts } from './ports.mjs';
import traverseModule from '@babel/traverse';
import { BuffSequences } from './buffSequences.mjs';
import { BuffAttributes } from './buffAttributes.mjs';
import { BuffStacking } from './buffStacking.mjs';
import { snake } from './symbols.mjs';

const source = 'src/core/combat/buffs/combatBuffs.ts';
const traverse = traverseModule.default ?? traverseModule;
const methods = {
  CombatBuff: {
    tick: ['deltaTime', 'tick'],
    triggerInternal: ['deltaTime', 'trigger'],
    recycleFinished: ['', 'recycle'],
  },
  CombatBuffContainer: {
    bindMember: ['buff', 'bind_member'],
    markRecyclePending: ['', 'mark_recycle_pending'],
    tick: ['deltaTime', 'tick_container'],
    recycleFinishedBuffs: ['', 'recycle_finished'],
    recycleMember: ['index buff', 'recycle_member'],
    add: ['definition sourceId options afterPublished beforeStack', 'add'],
  },
};

// 回收标志属于容器的推进计划。所有成员增删和标志读写都必须已由原生入口接管。
function bindPlan(e) {
  const container = [...e.info.classes.values()].find(c => c.name.name === 'CombatBuffContainer');
  if (!container) return;
  const pending = container.fields.find(p => p.key.id?.name === 'recyclePending');
  if (pending?.value?.type !== 'BooleanLiteral' || pending.value.value !== false)
    e.fail(container.node, 'Review initial Buff recycle state');
  const replacements = (e.nativeExpressions ??= new Map());
  replacements.set(pending.value, () => 'V::U');
  const states = [];
  traverse(container.node, {
    noScope: true,
    AssignmentExpression({ node }) {
      if (node.left.property?.id?.name !== 'state' || node.left.object?.type !== 'ThisExpression')
        return;
      const state = node.right;
      states.push(state.name ?? state.callee?.name);
      replacements.set(state, () => {
        const value = state.type === 'Identifier' ? e.read(e.sym(state)) : e.expr({ ...state });
        return `buffs::bind_container(h,s,${value})?`;
      });
    },
    PrivateName(path) {
      if (path.node === pending.key || path.node.id.name !== 'recyclePending') return;
      const method = path.findParent(
        p => p.node.type === 'ClassMethod' || p.node.type === 'ClassPrivateMethod',
      );
      if (
        !method ||
        !Object.hasOwn(methods.CombatBuffContainer, e.info.functions.get(method.node)?.name)
      )
        e.fail(path.node, 'Review Buff recycle state access');
    },
    CallExpression({ node }) {
      if (node.callee.object?.property?.id?.name !== 'members') return;
      if (
        ['push', 'splice', 'pop', 'shift', 'unshift', 'reverse', 'sort'].includes(
          node.callee.property?.name,
        )
      ) {
        const owner = container.node.body.body.find(
          s => s.start <= node.start && s.end >= node.end,
        );
        if (!['bindMember', 'recycleMember'].includes(owner?.key?.id?.name))
          e.fail(node, 'Review Buff member order');
      }
    },
  });
  if (states.join(' ') !== 'createBuffContainerState restoredState')
    e.fail(container.node, 'Review Buff container assembly and restoration');
}

// 这些回调只在同步生命周期操作中使用。直接保留 TS 函数体，捕获值随调用留在栈上。
const changes = {
  finish: {
    name: 'Finish',
    call: 'finishBuffLifecycle',
    traits: {
      BuffFinishHost:
        'addExtendTags finishAction endDuringEnable finishChildren removeExtendTags refreshStacking unregisterModifiers notifyFinished',
    },
  },
  enhance: {
    name: 'Enhance',
    call: 'enhanceBuffLifecycle',
    traits: { BuffEnhanceHost: 'changed refreshAttributes' },
  },
  decreaseEnhanceCount: {
    name: 'Decrease',
    call: 'decreaseBuffEnhancements',
    traits: {
      BuffEnhanceHost: 'changed refreshAttributes',
      BuffDecreaseHost: 'finish refreshStacking notify',
    },
  },
};

function expression(statement) {
  if (statement.type === 'ReturnStatement') return statement.argument;
  if (statement.type === 'ExpressionStatement') return statement.expression;
  if (statement.type === 'VariableDeclaration' && statement.declarations.length === 1)
    return statement.declarations[0].init;
}

/** 将 CombatBuff 和容器绑定到纯 Rust 调度，外部动作、定义事件仍由对应的 TS 函数处理。 */
export class BuffTick {
  constructor(emitter) {
    this.emitter = emitter;
    this.ports = new NativePorts(emitter);
    this.sequences = new BuffSequences(emitter);
    this.attributes = new BuffAttributes(emitter);
    this.stacking = new BuffStacking(emitter);
    this.events = [];
    this.bound = new Set();
    bindPlan(emitter);
  }

  method(f) {
    const stack = this.stacking.method(f);
    if (stack !== undefined) return stack;
    const sequence = this.sequences.method(f);
    if (sequence !== undefined) return sequence;
    const attributes = this.attributes.method(f);
    if (attributes !== undefined) return attributes;
    if (f.source !== source || !['ClassMethod', 'ClassPrivateMethod'].includes(f.node.type)) return;
    const owner = f.parentClass.name.name;
    const e = this.emitter;
    const check = ok => {
      if (!ok) e.fail(f.node, 'Review native ' + owner + '.' + f.name);
    };
    const key = owner + '.' + f.name;
    if (owner === 'CombatBuff') {
      if (f.name === 'createTickHost') {
        this.bound.add(key);
        return this.bindTick(f, check);
      }
      if (Object.hasOwn(changes, f.name)) {
        this.bound.add(key);
        return this.bindChange(f, changes[f.name], check);
      }
    }
    const spec = methods[owner];
    if (!spec || !Object.hasOwn(spec, f.name)) return;
    const [params, target] = spec[f.name];
    check(!f.captures.length && f.node.params.map(p => p.name).join(' ') === params);
    this.bound.add(key);
    if (owner === 'CombatBuff' && f.name === 'triggerInternal') {
      const call = expression(f.node.body.body.at(-1));
      check(call?.callee?.name === 'advanceBuffTriggers');
      const actions = call.arguments.at(-1).properties;
      check(
        actions?.length === 2 &&
          actions[0].key.name === 'isEnabled' &&
          actions[1].key.name === 'trigger',
      );
      const trigger = actions[1].value.body;
      check(
        trigger?.callee?.property?.name === 'trigger' &&
          trigger.callee.object?.property?.name === 'actions',
      );
    }
    const args = f.node.params.map((_, i) => `arg(args,${i})`);
    return `buffs::${target}(${['h', 's', ...args].join(',')})`;
  }

  callback(name, arrow, arity, check) {
    const fn = this.emitter.info.functions.get(arrow);
    check(
      fn &&
        !fn.captures.length &&
        arrow.type === 'ArrowFunctionExpression' &&
        arrow.params.length === arity,
    );
    this.events.push(`#[inline] pub fn ${snake(name)}(h:&Heap,o:V,args:&[V])->R {
      super::${fn.rustName}(h,V::U,o,args)
    }`);
  }

  bindTick(f, check) {
    const e = this.emitter;
    const body = f.node.body.body;
    check(!f.node.params.length && body.length === 1 && body[0].type === 'ReturnStatement');
    const actions = ['trigger', 'tickDuringEnable', 'canTimedGrow', 'growTimed', 'finishLifetime'];
    const entries = body[0].argument?.properties;
    check(entries?.length === actions.length);
    const flags = [];
    entries.forEach((p, i) => {
      check(p.type === 'ObjectProperty' && !p.computed && p.key.name === actions[i]);
      let arrow = p.value;
      if (i < 2) {
        check(
          arrow.type === 'ConditionalExpression' &&
            arrow.consequent.type === 'UnaryExpression' &&
            arrow.consequent.operator === 'void' &&
            arrow.consequent.argument.value === 0,
        );
        flags.push('!h.truth(' + e.expr(arrow.test) + ')');
        arrow = arrow.alternate;
      }
      if (i === 0) check(arrow.body?.callee?.property?.name === 'triggerInternal');
      else if (i === 1)
        check(
          arrow.body?.callee?.property?.name === 'tick' &&
            arrow.body.callee.object?.property?.id?.name === 'duringEnableAction',
        );
      else this.callback(actions[i], arrow, 0, check);
    });
    return 'buffs::bind(h,s,' + flags.join(',') + ')';
  }

  bindChange(f, spec, check) {
    const e = this.emitter;
    const body = f.node.body.body;
    const index = body.findIndex(s => expression(s)?.callee?.name === spec.call);
    check(index >= 0 && !f.captures.length);
    const statement = body[index];
    const call = expression(statement);
    const actions = call.arguments.at(-1).properties;
    const traits = Object.entries(spec.traits);
    check(actions?.length === traits.flatMap(([, names]) => names.split(' ')).length);
    const captures = new Set();
    const implementations = traits.map(([trait, names]) => {
      const functions = names.split(' ').map(name => {
        const property = actions.find(p => !p.computed && p.key.name === name);
        const fn = e.info.functions.get(property?.value);
        check(
          fn &&
            fn.outer === f &&
            fn.node.type === 'ArrowFunctionExpression' &&
            !fn.node.params.length,
        );
        fn.local = true;
        const values = fn.captures.map(sym => {
          check(sym.owner === f && !sym.boxed);
          captures.add(sym);
          return 'self.context.' + sym.rustName;
        });
        const [type, map] = name === 'finish' ? ['bool', '|v|self.heap.truth(v)'] : ['()', 'drop'];
        return `#[inline] fn ${snake(name)}(&self)->Result<${type},V>{
          super::${fn.rustName}(self.heap,&[${values.join(',')}],self.owner,&[]).map(${map})
        }`;
      });
      return `impl ${trait} for Buff<'_,${spec.name}>{\n${functions.join('\n')}\n}`;
    });
    const fields = [...captures].map(sym => 'pub ' + sym.rustName + ':V');
    this.events.push(`pub struct ${spec.name}{${fields.join(',')}}\n${implementations.join('\n')}`);
    const args = call.arguments.slice(1, -1).map(a => e.expr(a));
    check(
      args.length === (spec.name === 'Enhance' ? 0 : 1) &&
        call.arguments[0]?.property?.name === 'lifecycle',
    );
    const context = `buff_events::${spec.name}{${[...captures].map(sym => sym.rustName).join(',')}}`;
    const params = ['h', `&buffs::instance(h,s,${context})`, ...args];
    const invoke = `lifecycle_bridge::${snake(spec.name)}(${params.join(',')})?`;
    const result =
      statement.type === 'ReturnStatement'
        ? e.ret(invoke)
        : statement.type === 'VariableDeclaration'
          ? e.bind(statement.declarations[0].id, invoke)
          : invoke + ';';
    return [
      e.slots(f.node),
      ...f.node.params.map((p, i) => e.bind(p, `arg(args,${i})`)),
      ...body.slice(0, index).map(s => e.statement(s)),
      result,
      ...body.slice(index + 1).map(s => e.statement(s)),
      'Ok(V::U)',
    ].join('\n');
  }

  emit() {
    if (!this.bound.size) return '';
    for (const [owner, spec] of Object.entries(methods)) {
      const names = Object.keys(spec);
      if (owner === 'CombatBuff') names.push('createTickHost', ...Object.keys(changes));
      for (const name of names)
        if (!this.bound.has(owner + '.' + name))
          throw Error('Missing native binding ' + owner + '.' + name);
    }
    const ports = this.ports.emit('buffs', {
      read: `lifecycle trigger timeClock globalScaledDeltaSeconds selfScaledDeltaSeconds globalAndSelfScaledDeltaSeconds
             addingCooldowns memberIds instances recycleCallbackIds ignoreTagImmune applyTags tagPredefine stackingKey
             id addingCooldownSeconds ignoreAddingCooldown blackboard blackboardValues blackboardKey stackingType
             stackingGroups keywordEnhancements`,
      call: 'canAddTag',
      keys: 'global self buff',
      classes: {
        CombatBuff: {
          source,
          slots:
            '#state #tickHost #duringEnableAction definition #recycling #recycleCallbacks #stackingGroup instanceId sourceId owner blackboard',
          methods: 'applyKeywordEnhancements',
        },
        CombatBuffContainer: {
          source,
          slots:
            '#state #members #memberBindings #recyclePending #stackingGroups options attributes',
          methods: 'sourceEntityBlackboard #bindMember',
        },
        BuffStackingGroup: { methods: 'stack removeRecycled' },
        ActionBlackboard: { methods: 'assign getNumber' },
      },
      functions: 'createBuffStackingState',
    });
    const constructors = ['ActionBlackboard', 'BuffStackingGroup'].map(name => {
      const cls = [...this.emitter.info.classes.values()].find(c => c.name.name === name);
      const constructor = this.emitter.read(this.emitter.sym(cls.name));
      return `pub fn new_${snake(name)}(h:&Heap,args:&[V])->R{h.construct(${constructor},args)}`;
    });
    return `${ports}
      ${this.sequences.emit()}
      ${this.attributes.emit()}
      ${this.stacking.emit()}
      mod buff_events {
        use super::*;
        use super::battle::lifecycle::*;
        use super::buff_tick::Buff;
        ${[...this.events, ...constructors].join('\n')}
      }`;
  }
}
