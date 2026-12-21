// 构建期读取正式类型。下沉到程序前需要解析的引用和动态操作数由编译器显式指定。
import fs from 'node:fs';
import path from 'node:path';
import ts from 'typescript';

const root = path.resolve(import.meta.dirname, '..');
const contracts = path.resolve(root, '../../packages/game-data-contract/src');
const modules = [
  'actions',
  'modifiers',
  'buffs',
  'projectileSchedule',
  'primitives',
  'gameplayTags',
  'abilityEvents',
  'conditions',
];
const file = name => path.resolve(contracts, name + '.ts');
const program = ts.createProgram(modules.map(file), {
  noEmit: true,
  types: [],
  target: ts.ScriptTarget.ESNext,
  module: ts.ModuleKind.ESNext,
  moduleResolution: ts.ModuleResolutionKind.Bundler,
  allowImportingTsExtensions: true,
  strict: true,
  skipLibCheck: true,
});
const errors = ts.getPreEmitDiagnostics(program);
if (errors.length)
  throw Error(
    ts.formatDiagnostics(errors.slice(0, 5), {
      getCanonicalFileName: n => n,
      getCurrentDirectory: () => contracts,
      getNewLine: () => '\n',
    }),
  );
const checker = program.getTypeChecker();
function symbol(module, name) {
  const source = program.getSourceFile(file(module));
  const s = checker
    .getExportsOfModule(checker.getSymbolAtLocation(source))
    .find(x => x.name === name);
  if (!s) throw Error('Missing contract ' + module + '.' + name);
  return s;
}
function literal(t) {
  if (!t.isStringLiteral() || !/^[a-z][a-zA-Z0-9_]*$/.test(t.value))
    throw Error('Expected discriminant, got ' + checker.typeToString(t));
  return t.value;
}
function names(module, name) {
  const s = symbol(module, name);
  const tuple = checker.getTypeOfSymbolAtLocation(s, s.valueDeclaration);
  if (!checker.isTupleType(tuple)) throw Error('Expected tuple ' + name);
  return checker.getTypeArguments(tuple).map(literal);
}
const variants = names => Object.fromEntries(names.map(k => [k[0].toUpperCase() + k.slice(1), {}]));
const unions = {
  Stack: variants(names('buffs', 'BUFF_STACKING_TYPES')),
  Slot: variants(names('modifiers', 'ATTRIBUTE_MODIFIER_SLOTS')),
  Match: variants(names('gameplayTags', 'GAMEPLAY_TAG_QUERY_TYPES')),
  Compare: variants(names('primitives', 'COMPARISON_OPERATORS')),
  ProjectileCallbackEvent: variants(names('projectileSchedule', 'PROJECTILE_CALLBACK_EVENTS')),
};
const enums = {
  Signal: names('abilityEvents', 'ABILITY_EVENTS'),
  Zone: names('modifiers', 'DAMAGE_SCALE_ZONES'),
  Side: names('modifiers', 'DAMAGE_MODIFIER_SIDES'),
};
const records = {};
function fields(type, bindings) {
  function lower(t) {
    if (t.flags & ts.TypeFlags.TypeParameter) {
      const name = t.symbol.name;
      if (!bindings[name]) throw Error('Unbound contract parameter ' + name);
      return bindings[name];
    }
    if (checker.isArrayType(t)) return '[' + lower(checker.getTypeArguments(t)[0]) + ']';
    const name = t.aliasSymbol?.name ?? t.symbol?.name;
    if ((name && Object.hasOwn(unions, name)) || (name && Object.hasOwn(records, name)))
      return name;
    if (t.isUnion() && t.types.every(v => v.isStringLiteral())) {
      const values = t.types.map(literal);
      const existing = Object.keys(unions).find(
        k =>
          JSON.stringify(Object.keys(unions[k]).sort()) ===
          JSON.stringify(Object.keys(variants(values)).sort()),
      );
      if (existing) return existing;
    }
    throw Error('Unmapped contract type ' + checker.typeToString(t));
  }
  return Object.fromEntries(
    type.getProperties().map(prop => {
      const t = checker.getTypeOfSymbolAtLocation(prop, prop.declarations[0]);
      const optional = !!(prop.flags & ts.SymbolFlags.Optional);
      if (
        t.flags & ts.TypeFlags.Null ||
        (t.isUnion() && t.types.some(u => u.flags & ts.TypeFlags.Null))
      )
        throw Error('Nullable field needs explicit policy ' + prop.name);
      return [
        prop.name,
        (optional ? '?' : '') + lower(optional ? checker.getNonNullableType(t) : t),
      ];
    }),
  );
}
const declared = (mod, name) => checker.getDeclaredTypeOfSymbol(symbol(mod, name));
const callback = declared('projectileSchedule', 'ProjectileCallbackSchedule');
const kinds = checker.getNonNullableType(checker.getTypeOfPropertyOfType(callback, 'hitKind'));
unions.ProjectileHitKind = variants(kinds.types.map(literal));
records.ProjectileCallbackSchedule = fields(callback, { Frame: 'Value' });
records.ProjectileLaunchSchedule = fields(
  declared('projectileSchedule', 'ProjectileLaunchSchedule'),
  { Frame: 'Value' },
);
records.Modifier = fields(declared('modifiers', 'AttributeModifier'), {
  Attribute: 'usize',
  Value: 'Value',
});

const actions = {};
for (const a of declared('actions', 'CombatStepDefinition').types) {
  const kind = literal(checker.getTypeOfPropertyOfType(a, 'kind'));
  const params = checker.getTypeOfPropertyOfType(a, 'parameters');
  actions[kind] = {
    parameters: params.getProperties().map(p => p.name),
    children: a
      .getProperties()
      .map(p => p.name)
      .filter(p => !['key', 'parameters', 'kind'].includes(p)),
  };
}
const out = path.resolve(root, 'compiled');
fs.mkdirSync(out, { recursive: true });
fs.writeFileSync(
  path.join(out, 'contracts.mjs'),
  '// Generated from game-data-contract\n' +
    Object.entries({ records, unions, enums })
      .map(([name, x]) => 'export const ' + name + ' = ' + JSON.stringify(x, null, 2))
      .join('\n') +
    '\n',
);
fs.writeFileSync(path.join(out, 'actions.json'), JSON.stringify(actions, null, 2));
fs.writeFileSync(
  path.join(out, 'conditions.json'),
  JSON.stringify(names('conditions', 'COMBAT_CONDITION_KINDS'), null, 2),
);
console.log(
  Object.keys(records).length,
  'structs,',
  Object.keys(unions).length,
  'enums,',
  Object.keys(enums).length,
  'index tables,',
  Object.keys(actions).length,
  'actions from game-data-contract',
);
