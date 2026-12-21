import { NativePorts } from './ports.mjs';

const combat = 'src/core/combat/';
const timeline = combat + 'enemies/enemyLifecycle.ts';
const runtime = combat + 'enemies/enemyLifeRuntime.ts';
const assembly = combat + 'runtime/combatRuntimeAssembly.ts';

const methods = {
  EnemyLifecycle: [
    timeline,
    {
      alive: ['', 'alive'],
      present: ['', 'present'],
      usesDummyHealthChecks: ['', 'uses_dummy_health_checks'],
      advance: ['frame transition requestDeath', 'advance'],
      die: ['frame transition', 'confirm_death'],
    },
  ],
  EnemyLifeRuntime: [
    runtime,
    {
      advanceFrame: ['frame', 'advance_frame'],
      healthChanged: ['frame', 'health_changed'],
      die: ['frame', 'die'],
    },
  ],
  CombatRuntimeAssembly: [
    assembly,
    {
      enemyLife: ['id', 'enemy_life'],
      enemyPresent: ['id', 'enemy_present'],
    },
  ],
};

const drivers = {
  bindEnemyLives: ['advanceFrame', '', 'advance_all'],
  createFramePipeline: ['isEnemyAlive', 'id', 'is_enemy_alive'],
};

/** 一次装配的监听者仍交给 TS 绑定。帧入口不再为每个敌人创建过渡和死亡闭包。 */
export class Enemies {
  constructor(emitter) {
    this.emitter = emitter;
    this.ports = new NativePorts(emitter);
    const classes = new Set([...emitter.info.classes.values()].map(c => c.name.name));
    this.enabled = Object.keys(methods).every(name => classes.has(name));
    this.pending = new Set([
      ...Object.values(methods).flatMap(([, group]) =>
        Object.values(group).map(([, name]) => name),
      ),
      ...Object.values(drivers).map(([, , name]) => name),
    ]);
  }

  method(f) {
    if (!this.enabled || !f.parentClass) return;
    const cls = f.parentClass.name.name;
    if (!Object.hasOwn(methods, cls)) return;
    const [source, items] = methods[cls];
    let spec;
    if (f.node.type === 'ClassMethod' || f.node.type === 'ClassPrivateMethod') {
      if (!Object.hasOwn(items, f.name)) return;
      spec = items[f.name];
    } else if (cls === 'CombatRuntimeAssembly' && f.node.type === 'ArrowFunctionExpression') {
      const driver = drivers[f.outer.name];
      if (!driver || f.name !== driver[0] || !f.receiver) return;
      spec = driver.slice(1);
    } else return;
    const [params, target] = spec;
    if (
      f.source !== source ||
      f.node.static ||
      f.local ||
      f.visitor ||
      f.captures.length ||
      f.node.params.some(p => p.type !== 'Identifier') ||
      f.node.params.map(p => p.name).join(' ') !== params ||
      !this.pending.delete(target)
    )
      this.emitter.fail(f.node, 'Review enemy lifecycle binding ' + cls + '.' + f.name);
    const args = ['h', 's', ...f.node.params.map((_, i) => `arg(args,${i})`)];
    return `enemies::${target}(${args.join(',')})`;
  }

  emit() {
    if (!this.enabled) return '';
    if (this.pending.size) throw Error('Missing enemy bindings: ' + [...this.pending].join(', '));
    const e = this.emitter;
    const layout = e.layouts.record(
      ['kind', 'frame', 'previous', 'current'].map(key => e.literal(key)),
    );
    return (
      `const ENEMY_TRANSITION:u16=${layout};` +
      this.ports.emit('enemies', {
        read: `
        frame phase lastFrame spawnFrame deathFrame presenceChanges present kind alive runtimeState
        health transition spawn emit healthCleared died enemyInstances lifecycle
      `,
        write: 'phase lastFrame deathFrame',
        keys: `
        name RangeError spawn enter leave death unspawned present absent dead alive
        beforeSetHpDirectly ownerHpZero ownerDead
      `,
        classes: {
          EnemyLifecycle: { slots: 'program automaticDeath runtimeState #nextPresenceChange' },
          EnemyLifeRuntime: { slots: 'lifecycle vitals hooks #dying' },
          CombatRuntimeAssembly: {
            slots: '#enemyLives #options clock',
            methods: '#queryEntityLifeState',
          },
          CombatVitals: { methods: 'setHealthToZero' },
        },
        functions: 'runtimeTargetFromEntityId isEnemyInstanceId',
      })
    );
  }
}
