import { NativePorts } from './ports.mjs';
import { snake } from './symbols.mjs';
import traverseModule from '@babel/traverse';

const abilities = 'src/core/combat/abilities/';
const assembly = 'src/core/combat/runtime/combatRuntimeAssembly.ts';
const traverse = traverseModule.default ?? traverseModule;
const instanceFields =
  'finishing soulVitals identity state blackboard timedMarkers childRuntimes skillHosts resetCallbacks';
const dispatchFields = 'callbacks timeDilation hit queries';

// 两个投射物入口均按同一规则读取实体倍率。只绑定本分支的时钟引用，
// 实际倍率在每次生命周期和技能推进时重新读取，包括回调刚修改倍率的情况。
function bindClocks(e, seen, replace) {
  const current = [...e.info.classes.values()].find(
    c => c.name.name === 'CombatRuntimeAssembly',
  ).node;
  const restore = [...e.info.functions.values()].find(
    f => f.name === 'bindRestoredCombatProjectileRelations' && f.outer === e.info.top,
  );
  if (!restore) e.fail(current, 'Missing restored projectile clock');
  function clock(arrow, restored) {
    const scale = arrow?.body?.right;
    const call = scale?.left;
    const source = call?.callee?.object;
    const id = call?.arguments?.[0];
    if (
      arrow?.type !== 'ArrowFunctionExpression' ||
      arrow.body?.operator !== '*' ||
      arrow.body.left?.name !== 'COMBAT_FRAME_INTERVAL' ||
      scale?.operator !== '??' ||
      scale.right.value !== 1 ||
      call?.callee?.property?.name !== 'getEntityScale' ||
      source?.property?.name !== 'timeDilation' ||
      id?.callee?.name !== 'logicalAbilityEntityRuntimeId' ||
      (restored
        ? id.arguments[0]?.name !== 'instanceId' ||
          source.object?.property?.name !== 'shared' ||
          source.object.object?.property?.name !== 'foundation' ||
          source.object.object.object?.name !== 'options'
        : source.object?.type !== 'ThisExpression' ||
          id.arguments[0]?.object?.name !== 'entity' ||
          id.arguments[0]?.property?.name !== 'instanceId')
    )
      e.fail(arrow ?? current, 'Review ability entity time source');
    return source;
  }
  for (const node of [current, restore.node]) {
    const restored = node === restore.node;
    let restoredClock;
    traverse(node, {
      noScope: true,
      VariableDeclarator({ node }) {
        if (restored && node.id.name === 'resolveTickDeltaSeconds') {
          restoredClock = clock(node.init, true);
          replace('restored_clock', node.init, () => e.expr(restoredClock));
        }
      },
      NewExpression({ node }) {
        if (node.callee.name !== 'LogicalAbilityEntityRuntime') return;
        const ports = node.arguments[0]?.properties;
        const delta = ports?.find(p => p.key?.name === 'resolveDeltaSeconds')?.value;
        const hooks = ports?.find(p => p.key?.name === 'hooks')?.value;
        if (
          seen.has('entity_clock') ||
          hooks?.callee?.property?.id?.name !== 'createAbilityEntityEventHooks' ||
          delta?.params?.[0]?.name !== 'entity'
        )
          e.fail(node, 'Review entity assembly hooks');
        clock(delta, false);
        seen.add('entity_clock');
      },
      CallExpression({ node }) {
        if (node.callee.name !== 'bindProjectileCallbackLifecycle') return;
        const [callbacks, delta, hit, queries] = node.arguments;
        if (
          node.arguments.length !== 4 ||
          (restored && (!restoredClock || delta?.name !== 'resolveTickDeltaSeconds'))
        )
          e.fail(node, 'Review projectile dispatch ports');
        const source = restored ? delta : clock(delta, false);
        replace(
          restored ? 'restored_dispatch' : 'launch_dispatch',
          node,
          () =>
            `projectiles::callback_ports(h,${[callbacks, source, hit, queries].map(item => e.expr(item)).join(',')})`,
        );
      },
    });
  }
}

// 保留构造和切面恢复的校验与登记顺序。只把稳定入口及已经求值的时间表装配成原生计划。
function bindPlans(e, seen) {
  const replacements = (e.nativeExpressions ??= new Map());
  const replace = (name, expr, render) => {
    if (!expr || seen.has(name)) throw Error('Review projectile plan ' + name);
    seen.add(name);
    replacements.set(expr, render);
  };
  bindClocks(e, seen, replace);
  for (const f of e.info.functions.values()) {
    if (
      f.node.type === 'ClassPrivateMethod' &&
      f.parentClass.name.name === 'LogicalAbilityEntityRuntime' &&
      f.name === 'bindInstance'
    ) {
      const object = f.node.body.body[0]?.declarations?.[0]?.init;
      const markers = object?.properties?.find(p => p.key?.name === 'timedMarkers')?.value;
      if (
        object?.properties?.map(p => p.key?.name).join(' ') !== instanceFields ||
        markers?.callee?.name !== 'TimedMarkerContainer' ||
        markers.arguments[0]?.callee?.name !== 'logicalAbilityEntityRuntimeId' ||
        markers.arguments[0]?.arguments[0]?.property?.name !== 'instanceId'
      )
        e.fail(f.node, 'Review bound entity fields');
      seen.add('instance');
    }
    if (f.node.type !== 'ClassMethod') continue;
    const cls = f.parentClass.name.name;
    const body = f.node.body.body;
    if (cls === 'LogicalAbilityEntityRuntime' && f.node.kind === 'constructor') {
      const [hooks, clock] = body.map(s => s.expression);
      if (
        hooks?.left?.property?.id?.name !== 'hooks' ||
        clock?.left?.property?.id?.name !== 'resolveDeltaSeconds' ||
        clock.right.operator !== '??'
      )
        e.fail(f.node, 'Review entity clock binding');
      replace(
        'entity_plan',
        clock.right,
        () => `projectiles::entity_plan(h,s,${e.expr({ ...clock.right })})?`,
      );
    }
    if (cls !== 'ProjectileLifecycleRuntime') continue;
    if (f.node.kind === 'constructor') {
      const lifecycle = body[0].expression;
      if (
        lifecycle?.left?.property?.name !== 'buffLifecycle' ||
        lifecycle.right.name !== 'buffLifecycle'
      )
        e.fail(f.node, 'Review projectile Buff binding');
      replace(
        'projectile_plan',
        lifecycle.right,
        () => `projectiles::projectile_plan(h,${e.read(e.sym(lifecycle.right))})?`,
      );
    } else if (f.name === 'launch') {
      const locals = body.flatMap(s => s.declarations ?? []);
      const id = locals.find(d => d.id.name === 'instanceId')?.id;
      const object = locals.find(d => d.id.name === 'binding')?.init;
      const reset = object?.properties?.at(-1);
      if (
        !id ||
        reset?.key?.name !== 'resetRegistrations' ||
        f.node.params[0]?.name !== 'request' ||
        object.properties[1]?.key?.name !== 'resolveTickDeltaSeconds' ||
        object.properties[2]?.key?.name !== 'beforeReset'
      )
        e.fail(f.node, 'Review projectile launch');
      replace(
        'launch_binding',
        object,
        () =>
          `projectiles::bind_host(h,s,${e.read(e.sym(id))},${e.read(e.sym(f.node.params[0]))},${e.expr(reset.value)})?`,
      );
    } else if (f.name === 'bindRestoredRelations') {
      traverse(f.node, {
        noScope: true,
        CallExpression({ node }) {
          if (node.callee.object?.name !== 'bindings' || node.callee.property?.name !== 'set')
            return;
          const [id, object] = node.arguments;
          const ports = object.properties?.[0]?.argument;
          const reset = object.properties?.at(-1);
          if (
            id.name !== 'id' ||
            reset?.key?.name !== 'resetRegistrations' ||
            ports?.name !== 'ports'
          )
            e.fail(node, 'Review restored projectile host');
          replace(
            'restore_binding',
            object,
            () =>
              `projectiles::bind_host(h,s,${e.expr(id)},${e.expr(ports)},${e.expr(reset.value)})?`,
          );
        },
      });
    }
  }
}
const bindings = {
  resolveProjectileSchedule: ['resolveProjectileSchedule', 'schedule resolve', 'resolve_schedule'],
  advanceProjectileSchedule: [
    'projectileScheduleExecution',
    'state deltaSeconds isActive invoke',
    'advance_schedule',
  ],
  createProjectileScheduleState: [
    'state/projectileScheduleState',
    'definition',
    'new_schedule',
    'definition elapsedFrames nextTriggerIndices',
  ],
  launchProjectile: [
    'projectileLifecycleExecution',
    'state instanceId request',
    'launch',
    'faction schedule originCastId callbacks hitTargets entityBlackboard buffs instanceId source phase remainingSeconds recycleDelaySeconds resetListeners',
  ],
  finishProjectileByAction: [
    'projectileLifecycleExecution',
    'state instanceId',
    'finish_by_action',
  ],
};

const methods = {
  ProjectileLifecycleRuntime: {
    advanceFrame: 'advance_frame',
    beginAbilityFrame: 'begin_ability_frame',
    advanceAbilityFrame: 'advance_ability_frame',
  },
  LogicalAbilityEntityRuntime: {
    advanceFrame: 'advance_entities',
  },
};

// 闭包在新建或恢复时绑定一次。按捕获变量名查槽，禁止依赖遍历顺序或绕开可变绑定。
const callbacks = {
  invokeScheduledCallback: ['index', 'callbacks hit queries', 'invoke_scheduled'],
  beforeReset: ['', 'callbacks', 'before_reset'],
  advanceFrame: ['', 'resolveTickDeltaSeconds callbacks', 'advance_callbacks'],
};

export class Projectiles {
  constructor(emitter) {
    this.emitter = emitter;
    this.ports = new NativePorts(emitter);
    this.seen = new Set();
    this.enabled = [...emitter.info.classes.values()].some(
      c => c.name.name === 'CombatRuntimeAssembly',
    );
    if (this.enabled) bindPlans(emitter, this.seen);
  }

  method(f) {
    if (!this.enabled) return;
    const e = this.emitter;
    const check = (ok, reason = '') => {
      if (!ok) e.fail(f.node, 'Review native projectile binding ' + f.name + ' ' + reason);
    };
    const bind = (name, params, extra = []) => {
      const args = f.node.params;
      check(!f.local && !f.visitor && args.every(p => p.type === 'Identifier'));
      check(args.map(p => p.name).join(' ') === params, 'parameters');
      check(!this.seen.has(name), 'duplicate');
      this.seen.add(name);
      return ['h', ...extra, ...args.map((_, i) => `arg(args,${i})`)];
    };
    const call = (name, args) => `projectiles::${name}(${args.join(',')})`;
    const closure = (name, params, captures, owner) => {
      const names = captures.split(' ');
      check(f.captures.length === names.length, 'captures');
      const slots = names.map(key => {
        const i = f.captures.findIndex(sym => sym.name === key && !sym.boxed);
        check(i >= 0, 'missing capture ' + key);
        return `h.capture(_closure,${i})`;
      });
      return call(name, bind(name, params, owner ? ['s', ...slots] : slots));
    };

    if (
      f.node.type === 'FunctionDeclaration' &&
      f.outer === e.info.top &&
      Object.hasOwn(bindings, f.name)
    ) {
      const [file, params, name, fields] = bindings[f.name];
      const directory = file.startsWith('state/') ? 'src/core/combat/' : abilities;
      check(f.source === directory + file + '.ts' && !f.captures.length, 'module');
      const args = bind(name, params);
      if (fields) args.push(e.layouts.record(fields.split(' ').map(field => e.literal(field))));
      return call(name, args);
    }
    const cls = f.parentClass?.name.name;
    if (f.source === assembly && cls === 'CombatRuntimeAssembly') {
      if (f.node.type === 'ClassPrivateMethod' && f.name === 'tickEntityBuffs') {
        const advance = f.node.body.body.at(-1).expression;
        check(
          advance?.callee?.property?.name === 'advanceWithDeltas' &&
            advance.arguments[0]?.right?.callee?.name === 'uniformAbilityTickDeltas',
        );
        return call('tick_entity_buffs', bind('tick_entity_buffs', 'instanceId', ['s']));
      }
      if (f.node.type === 'ArrowFunctionExpression' && f.receiver) {
        const entity = f.outer.name === 'createAbilityEntityEventHooks';
        const projectile = f.outer.name === 'projectileBuffLifecycle';
        if (
          (entity && ['tickBuffs', 'recycleBuffs'].includes(f.name)) ||
          (projectile && ['tick', 'recycleFinished'].includes(f.name))
        ) {
          const tick = f.name.startsWith('tick');
          const args = bind(f.name, entity ? 'entity' : 'instanceId', ['s']);
          if (entity) args[2] = `projectiles_ports::read::instance_id(h,${args[2]})?`;
          return call(tick ? 'tick_entity_buffs' : 'recycle_entity_buffs', args);
        }
      }
    }
    if (f.source === abilities + 'callbackSkillHost.ts') {
      if (cls === 'EntitySkillHostGroup' && f.node.type === 'ClassMethod') {
        if (f.name === 'ability') {
          const init = f.node.body.body[0]?.expression?.right;
          const clock = init?.arguments?.[0]?.properties?.find(
            p => p.key.name === 'resolveTickDeltas',
          )?.value.body;
          check(
            init?.callee?.name === 'AbilitySystemRuntime' &&
              clock?.callee?.name === 'uniformAbilityTickDeltas' &&
              clock.arguments[0]?.property?.id?.name === 'delta',
            'entity ability clock',
          );
          this.seen.add('uniform_clock');
        }
        if (f.name === 'advance')
          return call('advance_group', bind('advance_group', 'deltaSeconds', ['s']));
      }
      if (
        f.node.type === 'ArrowFunctionExpression' &&
        f.outer.name === 'create' &&
        f.name === 'advance'
      ) {
        check(
          f.node.body?.callee?.object?.name === 'group' &&
            f.node.body.callee.property?.name === 'advance',
        );
        return closure('advance_group_callback', 'deltaSeconds', 'group', false);
      }
    }
    if (
      f.node.type === 'ClassMethod' &&
      Object.hasOwn(methods, cls) &&
      Object.hasOwn(methods[cls], f.name)
    ) {
      const file =
        cls === 'ProjectileLifecycleRuntime'
          ? 'projectileLifecycleRuntime'
          : 'logicalAbilityEntityRuntime';
      check(f.source === abilities + file + '.ts' && !f.node.static && !f.captures.length);
      const name = methods[cls][f.name];
      return call(name, bind(name, '', ['s']));
    }
    if (f.node.type !== 'ArrowFunctionExpression') return;
    if (
      cls === 'ProjectileLifecycleRuntime' &&
      f.outer.name === 'launch' &&
      f.name === 'startSchedule'
    ) {
      check(f.source === abilities + 'projectileLifecycleRuntime.ts' && f.receiver);
      return closure('start_schedule', '', 'instanceId binding', true);
    }
    if (f.outer.name === 'bindProjectileCallbackLifecycle' && Object.hasOwn(callbacks, f.name)) {
      check(f.source === abilities + 'projectileCallbackRuntime.ts');
      const [params, captures, name] = callbacks[f.name];
      return closure(name, params, captures, false);
    }
  }

  emit() {
    if (!this.enabled) return '';
    const required = [
      ...Object.values(bindings).map(item => item[2]),
      ...Object.values(methods).flatMap(group => Object.values(group)),
      ...Object.values(callbacks).map(item => item[2]),
      'start_schedule',
      'entity_plan',
      'projectile_plan',
      'restore_binding',
      'launch_binding',
      'entity_clock',
      'instance',
      'restored_clock',
      'restored_dispatch',
      'launch_dispatch',
      'uniform_clock',
      'tick_entity_buffs',
      'tickBuffs',
      'tick',
      'recycleBuffs',
      'recycleFinished',
      'advance_group',
      'advance_group_callback',
    ];
    const missing = required.filter(name => !this.seen.has(name));
    if (missing.length) throw Error('Missing projectile bindings: ' + missing.join(', '));
    const layout = fields =>
      this.emitter.layouts.record(fields.split(' ').map(field => this.emitter.literal(field)));
    const offsets = [instanceFields, dispatchFields].flatMap(fields =>
      fields.split(' ').map((k, i) => `pub const ${snake(k).toUpperCase()}:usize=${i};`),
    );
    return (
      `mod projectile_layouts{
      pub const DISPATCH:u16=${layout(dispatchFields)};
      pub const INSTANCE:u16=${layout(instanceFields)};
      ${offsets.join('\n')}
    }` +
      this.ports.emit('projectiles', {
        read: `
        instances instanceId phase source state identity definition schedule callbacks triggerFrames
        elapsedFrames endFrame nextTriggerIndices recycleDelaySeconds remainingSeconds
        originCastId entityBlackboard faction hitTargets buffs resetListeners resetRegistrations
        admittedAbilities abilityRuntime resolveTickDeltaSeconds invokeScheduledCallback beforeReset
        tick recycleFinished recycled released event kind hitKind blockOnMiss
        inputTarget targets onlyHitTargets hitTagFilter
        pendingRelease pendingReleaseReason deathReleaseDelaySeconds pendingReleaseElapsedSeconds
        elapsedDurationSeconds remainingDurationSeconds tickBuffs recycleBuffs entries
      `,
        write: `
        triggerFrames callbacks endFrame phase remainingSeconds elapsedFrames admittedAbilities
        pendingReleaseElapsedSeconds elapsedDurationSeconds remainingDurationSeconds
      `,
        keys: `
        name RangeError active finished marked reset source collisionOrBlock hit block spatialPoint
        explicit durationExpired abilityEntity resetRegistrations
      `,
        call: 'advance end advanceFrame advanceWithDeltas recycleFinishedBuffs resolveTargets canHit matchesTags',
        records: {
          entityTarget: 'kind instanceId',
          dispatch: dispatchFields,
          callbackPort: 'invokeScheduledCallback',
        },
        classes: {
          CombatRuntimeAssembly: { source: assembly, slots: '#abilityEntityBuffs timeDilation' },
          BuffDefinitionOperationTarget: { slots: 'container' },
          ProjectileLifecycleRuntime: {
            slots: '#state #bindings #resetHandlers buffLifecycle',
            methods: '#requireRelations',
          },
          ProjectileCallbackRuntime: { slots: 'runtimeState #host', methods: 'invoke' },
          LogicalAbilityEntityRuntime: {
            slots: '#instances #hooks #resolveDeltaSeconds',
            methods: 'finish',
          },
          EntitySkillHostGroup: { slots: '#skills #delta #ability', methods: 'ability' },
          TimedMarkerContainer: { slots: 'ownerId runtimeState', methods: 'sweep' },
        },
        functions: `
        runtimeTargetEntityId createActionBlackboardState createProjectileScheduleState
        projectileFrameIssue projectileCollisionOrBlockIssue
        logicalAbilityEntityRuntimeId uniformAbilityTickDeltas
      `,
      })
    );
  }
}
