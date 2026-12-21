import { NativePorts } from './ports.mjs';
import { snake, moduleAt } from './symbols.mjs';

const attributes = 'src/core/combat/attributes/combatAttributes.ts';
const execution = 'src/core/combat/attributes/combatAttributeExecution.ts';
const buffs = 'src/core/combat/buffs/combatBuffs.ts';
const active = 'src/core/combat/buffs/activeBuffAttributes.ts';

const bindings = {
  [attributes]: {
    global: { attributeModifierValues: 'slot value' },
    CombatAttributeSet: {
      get: 'attribute filter=all',
      getArmed: 'attribute filter=all',
      getWithAdditionalModifiers: 'attribute values',
      has: 'attribute',
      beforeChange: 'attribute',
      afterChange: 'attribute previous',
      batchChanges: 'update',
      addModifier: 'modifier',
      removeModifier: 'modifier',
      clearInstantModifiers: '',
    },
  },
  [execution]: {
    global: {
      cloneCombatAttributes: 'source target',
      createCombatAttributeModifier: 'attribute values source timing',
      addCombatAttributeModifier: 'state modifier',
      removeCombatAttributeModifier: 'state modifier',
    },
  },
  [buffs]: {
    CombatBuffContainer: { captureAttributeModifierDetails: 'side' },
    CombatBuff: {
      createAttributeModifiers: '',
      removeAttributeModifiers: '',
      replaceAttributeModifiers: 'replacements',
      refreshAttributeModifierValues: '',
    },
  },
  [active]: { global: { mapActiveBuffAttributes: 'state project' } },
};

function declaration(e, name) {
  const decl = e.info.top.node.body
    .filter(n => n.type === 'VariableDeclaration')
    .flatMap(n => n.declarations)
    .find(d => d.id.name === name);
  if (!decl) throw Error('Missing Buff attribute binding ' + name);
  return decl.init;
}

// 槽位顺序、单位值和来源编号都取自当前版本的数据契约。
// 创建修正时保留每个对象的身份，不把相同数值的不同层合并。
function modifierFields(e) {
  const slots = declaration(e, 'ATTRIBUTE_MODIFIER_SLOTS');
  const identity = declaration(e, 'ATTRIBUTE_MODIFIER_IDENTITY');
  const sources = declaration(e, 'ATTRIBUTE_MODIFIER_SOURCES');
  const fields = identity.arguments?.[0]?.properties;
  const names =
    'addition multiplier finalAddition finalMultiplier baseAddition baseMultiplier baseFinalAddition baseFinalMultiplier';
  if (
    !Array.isArray(fields) ||
    identity.callee?.property?.name !== 'freeze' ||
    fields.length !== 8 ||
    slots.elements?.length !== 8 ||
    fields.map(p => p.key?.name).join(' ') !== names ||
    fields.some(
      (p, i) =>
        p.computed ||
        p.key?.name !== slots.elements[i]?.value ||
        p.value?.type !== 'NumericLiteral',
    )
  )
    e.fail(identity, 'Review Buff attribute slots');
  const source = name => {
    const p = sources.properties.find(p => p.key?.name === name);
    if (
      p?.value.type === 'UnaryExpression' &&
      p.value.operator === '-' &&
      p.value.argument.type === 'NumericLiteral'
    )
      return -p.value.argument.value;
    if (p?.value.type !== 'NumericLiteral')
      e.fail(sources, 'Review attribute modifier source ' + name);
    return p.value.value;
  };
  const keys = fields.map(p => e.literal(p.key.name));
  const layout = e.layouts.record(keys);
  const modifier = e.layouts.record(
    ['attribute', 'values', 'source', 'timing'].map(n => e.literal(n)),
  );
  return `mod buff_attribute_fields {
    use super::V;
    pub const BUFF:f64=${source('buff')}.;
    pub const ALL:i32=${source('all')};
    pub const INSTANT:f64=${source('instant')}.;
    pub const VALUES:u16=${layout};
    pub const MODIFIER:u16=${modifier};
    pub const SLOTS:[V;8]=[${keys.join(',')}];
    pub fn identity()->[V;8] { [${fields.map(p => `V::num(${p.value.value}f64)`).join(',')}] }
  }`;
}

export class BuffAttributes {
  constructor(emitter) {
    this.emitter = emitter;
    this.ports = new NativePorts(emitter);
    this.enabled = [...emitter.info.classes.values()].some(
      cls => cls.name.name === 'CombatBuff' && moduleAt(emitter.code, cls.node) === buffs,
    );
    this.pending = new Set(
      Object.values(bindings).flatMap(binding =>
        Object.values(binding).flatMap(group => Object.keys(group)),
      ),
    );
  }

  method(f) {
    if (!this.enabled || !Object.hasOwn(bindings, f.source)) return;
    const top = f.outer === this.emitter.info.top && f.node.type === 'FunctionDeclaration';
    if (!top && !['ClassMethod', 'ClassPrivateMethod'].includes(f.node.type)) return;
    const spec = bindings[f.source][top ? 'global' : f.parentClass.name.name];
    if (!spec || !Object.hasOwn(spec, f.name)) return;
    if (
      f.captures.length ||
      f.node.params
        .map(p =>
          p.type === 'AssignmentPattern' && p.right.object?.name === 'ATTRIBUTE_MODIFIER_SOURCES'
            ? p.left.name + '=' + p.right.property.name
            : p.name,
        )
        .join(' ') !== spec[f.name] ||
      !this.pending.delete(f.name)
    )
      this.emitter.fail(f.node, 'Review attribute binding ' + f.name);
    if (f.name === 'captureAttributeModifierDetails') {
      const call = f.node.body.body[0]?.argument;
      const project = this.emitter.info.functions.get(call?.arguments?.[1]);
      if (
        call?.callee?.name !== 'mapActiveBuffAttributes' ||
        !project ||
        project.receiver ||
        project.captures.length !== 1 ||
        project.captures[0].name !== 'side' ||
        project.captures[0].boxed
      )
        this.emitter.fail(f.node, 'Review active Buff modifier projection');
      project.local = true;
      this.project = project.rustName;
    }
    const args = top ? ['h'] : ['h', 's'];
    args.push(...f.node.params.map((_, i) => `arg(args,${i})`));
    return `buff_attributes::${snake(f.name)}(${args.join(',')})`;
  }

  emit() {
    if (!this.enabled) return '';
    if (this.pending.size)
      throw Error('Missing Buff attribute bindings ' + [...this.pending].join(', '));
    return (
      modifierFields(this.emitter) +
      `fn project_buff_modifier(h:&Heap,side:V,args:&[V])->R {${this.project}(h,&[side],V::U,args)}` +
      this.ports.emit('buff_attributes', {
        read: `attribute source values timing attributeModifiers attributes modifiers instantModifiers
        definitions modifiersByAttribute lifecycle kind id enhanceCount enabled rawValues rawOverrides rawBeneathOverrides
        memberIds instances`,
        write: 'modifiers instantModifiers',
        call: 'resolveAttributeSelector onBuffAttributeModifiersRefreshed',
        keys: 'TypeError name',
        classes: {
          CombatAttributeSet: {
            source: attributes,
            slots: '#state #revision #batching #observers',
          },
        },
        functions: 'resolveBuffAttributeModifierValues',
      })
    );
  }
}
