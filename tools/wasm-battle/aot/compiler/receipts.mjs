import { NativePorts } from './ports.mjs';

// 记录接口的参数和类型来自正式战斗内核。历史读取只在内核内部用作有序迭代。
const sources = {
  CombatReceiptHistory: 'combatReceiptHistory',
  CombatReceiptView: 'combatReceiptHistory',
  CombatReceiptCollector: 'combatReceipt',
};
const bindings = {
  CombatReceiptHistory: {
    constructor: ['saved', 'history'],
    append: ['entry dataOwnership', 'append'],
    '#seal': ['', 'seal'],
    snapshot: ['', 'snapshot'],
  },
  CombatReceiptView: {
    constructor: ['', 'view'],
    length: ['', 'length'],
    entries: ['fromSequence toSequence', 'entries'],
    get: ['sequence', 'get'],
    toArray: ['', 'array'],
  },
  CombatReceiptCollector: {
    constructor: ['saved', 'collector'],
    record: ['entry dataOwnership', 'record'],
  },
};

export class Receipts {
  constructor(emitter) {
    this.emitter = emitter;
    this.ports = new NativePorts(emitter);
    this.pending = new Set(
      Object.entries(bindings).flatMap(([owner, defs]) =>
        Object.keys(defs).map(key => owner + '.' + key),
      ),
    );
    this.pending.add('viewOf');
  }
  method(f) {
    const top =
      f.node.type === 'FunctionDeclaration' &&
      f.outer === this.emitter.info.top &&
      f.name === 'viewOf';
    if (!top && (!['ClassMethod', 'ClassPrivateMethod'].includes(f.node.type) || f.node.static))
      return;
    const owner = top ? 'CombatReceiptView' : f.parentClass.name.name;
    const field = f.node.key;
    const name = top ? 'viewOf' : field.type === 'PrivateName' ? '#' + field.id.name : field.name;
    if (!top && (!bindings[owner] || !Object.hasOwn(bindings[owner], name))) return;
    const key = top ? 'viewOf' : owner + '.' + name;
    const [params, target] = top ? ['head length', 'view_of'] : bindings[owner][name];
    const actual = f.node.params.map(p => p.name ?? p.left?.name).join(' ');
    if (
      !this.pending.delete(key) ||
      f.source !== `src/core/combat/receipt/${sources[owner]}.ts` ||
      actual !== params
    )
      this.emitter.fail(f.node, 'Review receipt binding ' + key);
    const args = f.node.params.map((_, i) => `arg(args,${i})`);
    if (!top) args.unshift('s');
    return `receipts::${target}(h,${args.join(',')})`;
  }
  emit() {
    if (this.pending.size) throw Error('Missing receipt bindings ' + [...this.pending].join(', '));
    this.emitter.layouts.extend('receipt_layout', ['event', 'frame', 'time'], 'sequence');
    return this.ports.emit('receipts', {
      records: {
        team: 'frame time event data sequence',
        skill: 'frame time event sourceId data sequence',
        targeted: 'frame time event sourceId targetId data sequence',
        produced: 'frame time event sourceId producedBy data sequence',
        targetedProduced: 'frame time event sourceId producedBy targetId data sequence',
      },
      read: 'event data hitIdentity targetId',
      keys: `subject producedBy runtimeSource damageTags data buffDamageEffects buffAttributeEffects
        skillMultiplierCalculation appliedDamageModifiers sequence take copy restore DamageApplied CharacterPassiveUiValueChanged`,
      classes: {
        CombatReceiptView: { construct: true, slots: '#array #segments' },
        CombatReceiptHistory: {
          construct: true,
          slots: '#head #tail #view #count #identity #cursors',
        },
        CombatReceiptCollector: {
          slots: '#hitIdentities history #passiveUiValues',
          methods: '#recordPassiveUiValue',
        },
        HitIdentityIndex: { construct: true, methods: 'observeCreation restoreHit' },
      },
    });
  }
}
