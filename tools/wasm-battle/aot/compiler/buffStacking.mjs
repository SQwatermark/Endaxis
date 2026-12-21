import { NativePorts } from './ports.mjs';
import { snake } from './symbols.mjs';
import traverseModule from '@babel/traverse';
const traverse = traverseModule.default ?? traverseModule;

const groups = 'src/core/combat/buffs/buffStackingExecution.ts';
const targets = 'src/core/combat/buffs/buffDefinitionOperationTarget.ts';
const methods = {
  [groups]: {
    owner: 'BuffStackingGroup',
    adapter: 'buff_stacking',
    params: {
      stack: 'definition sourceId options',
      refreshAfterFinish: '',
      refreshAfterEnhanceDecrease: '',
      canTimedGrow: 'buff',
    },
  },
  [targets]: {
    owner: 'BuffDefinitionOperationTarget',
    adapter: 'buff_application',
    params: { apply: 'request', applyScoped: 'request', '#apply': 'request' },
  },
};

// 目标的内联定义索引与只读事件端口在构造时绑定。缓存键仍为定义对象本身，
// 同一个对象换 ID 时沿用 #bindInlineDefinition 中的再绑定逻辑。
function bindTarget(e) {
  const cls = [...e.info.classes.values()].find(c => c.name.name === methods[targets].owner);
  if (!cls) return;
  const init = cls.node.body.body.find(n => n.kind === 'constructor');
  const field = cls.fields.find(p => p.key.id?.name === 'inlineDefinitions');
  if (
    init?.params.map(p => p.name ?? p.left?.name).join(' ') !== 'container definitions bindings' ||
    field?.value?.callee?.name !== 'WeakMap' ||
    field.value.arguments.length
  )
    e.fail(cls.node, 'Review Buff target configuration');
  const replace = (e.nativeExpressions ??= new Map());
  replace.set(
    field.value,
    () =>
      `buff_application::bind(h,${e.read(e.sym(init.params[1]))},${e.read(e.sym(init.params[2].left))})?`,
  );
  const used = [];
  traverse(cls.node, {
    noScope: true,
    PrivateName(path) {
      if (path.node === field.key || path.node.id.name !== 'inlineDefinitions') return;
      const member = path.parentPath.parentPath;
      const call = member.parent;
      const name = member.node.property?.name;
      if (
        call.type !== 'CallExpression' ||
        call.callee !== member.node ||
        !['get', 'set'].includes(name) ||
        call.arguments.length !== (name === 'get' ? 1 : 2) ||
        path.parent.object?.type !== 'ThisExpression'
      )
        e.fail(path.node, 'Review inline Buff definition cache');
      used.push(name);
      replace.set(call, () =>
        name === 'get'
          ? `h.map_value(buff_application::inline(h,s),${e.expr(call.arguments[0])})`
          : `h.table_call(buff_application::inline(h,s),"set",&[${call.arguments.map(a => e.expr(a)).join(',')}])?`,
      );
    },
  });
  if (used.join(' ') !== 'get set') e.fail(cls.node, 'Missing inline Buff definition cache');
}

export class BuffStacking {
  constructor(emitter) {
    this.emitter = emitter;
    this.ports = new NativePorts(emitter);
    this.seen = new Set();
    bindTarget(emitter);
  }

  method(f) {
    if (
      !Object.hasOwn(methods, f.source) ||
      !['ClassMethod', 'ClassPrivateMethod'].includes(f.node.type)
    )
      return;
    const spec = methods[f.source];
    const method = f.node.type === 'ClassPrivateMethod' ? '#' + f.name : f.name;
    if (f.parentClass.name.name !== spec.owner || !Object.hasOwn(spec.params, method)) return;
    if (
      f.captures.length ||
      this.seen.has(method) ||
      f.node.params.map(p => p.name).join(' ') !== spec.params[method]
    )
      this.emitter.fail(f.node, 'Review Buff method ' + spec.owner + '.' + method);
    this.seen.add(method);
    const args = ['h', 's', ...f.node.params.map((_, i) => `arg(args,${i})`)];
    const action = method === '#apply' ? 'apply_scoped' : snake(method);
    return `${spec.adapter}::${action}(${args.join(',')})`;
  }

  emit() {
    const hasTarget = [...this.emitter.info.classes.values()].some(
      c => c.name.name === methods[targets].owner,
    );
    for (const [source, spec] of Object.entries(methods)) {
      if (source === targets && !hasTarget) continue;
      for (const name of Object.keys(spec.params))
        if (!this.seen.has(name)) throw Error('Missing Buff method ' + spec.owner + '.' + name);
    }
    const stacking = this.ports.emit('buff_stacking', {
      read: 'priority skillCastInfo members currentStackCount maxStackCount',
      write: 'currentStackCount maxStackCount',
      keys: `stack highPriority highPriorityWithMaxStack unlimited unique modify refresh extend overwriteDuration
             enhance enhanceAndRefresh enhanceAndOverwriteDuration timedGrowingEnhance other`,
      classes: {
        BuffStackingGroup: { source: groups, slots: 'owner key runtimeState #members' },
        CombatBuffContainer: { methods: 'allocateBuff' },
        CombatBuff: {
          methods: `enable disable modify finish enhance executeBeforeEnhance executeAfterEnhance
          resetTimedGrowthPeriod refreshDuration extendDuration overwriteDuration attachStackingGroup`,
        },
      },
      functions: 'resolveBuffCount resolveBuffDuration incomingBlackboard',
    });
    if (!hasTarget) return stacking;
    return (
      stacking +
      this.ports.emit('buff_application', {
        read: `definition buffId sourceId sourceActionId partTransferInfo physicalInflictionType producedBy
        skillCastInfo isExtra iconDurationSourceTargetId ownerId applyScoped beforeImmunityEvents termination isTerminated message`,
        keys: `partTransferInfo physicalInflictionType producedBy targetId buffId sourceId buffTags skillCastInfo
        isExtra iconDurationSourceTargetId cause termination isTerminated`,
        call: 'get beforeOutput beforeAdded onBeforeBuffApplied onBeforeBuffAdded onBuffApplied onOutputBuff',
        classes: {
          BuffDefinitionOperationTarget: {
            source: targets,
            slots: 'container #inlineDefinitions #resolveApplicationRecipient',
            methods: '#bindInlineDefinition',
          },
          CombatBuffContainer: { slots: 'ownerId' },
        },
        functions: 'copyEnemyPartTransferInfo',
      })
    );
  }
}
