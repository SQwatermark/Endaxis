import traverseModule from '@babel/traverse';
import { nameSymbols } from './symbols.mjs';

const traverse = traverseModule.default ?? traverseModule;

/** 给每个词法绑定分配唯一编号。函数捕获的可变绑定共享同一个槽位。 */
export function analyze(ast) {
  const symbols = new Map(),
    names = new Map(),
    privateIds = new Map();
  const functions = new Map(),
    classes = new Map(),
    scopes = new Map(),
    hoist = new Map();
  const globals = [];
  const top = { node: ast.program, id: 0, captures: [], superClass: null };
  functions.set(ast.program, top);
  function describe(node, outer, parentClass, parent) {
    const f = {
      node,
      outer,
      id: functions.size,
      captures: [],
      parentClass,
      name:
        node.id?.name ??
        node.key?.name ??
        node.key?.id?.name ??
        (parent.type === 'VariableDeclarator' ? parent.id.name : parent.key?.name) ??
        '',
    };
    functions.set(node, f);
    return f;
  }
  function declaration(binding) {
    const owner = scopes.get(binding.scope.getFunctionParent()?.block) ?? top;
    const global = owner === top;
    const id = symbols.size;
    const name = binding.identifier.name;
    const path = binding.path;
    const isFn = path.isFunctionDeclaration();
    const early = binding.referencePaths.some(
      p =>
        p.node.start < (path.node.end ?? 0) && p.getFunctionParent() !== path.getFunctionParent(),
    );
    const boxed = !global && (!binding.constant || isFn || early);
    const sym = {
      owner,
      id,
      name,
      boxed,
      global,
      mutable: !binding.constant,
      fn: isFn ? functions.get(path.node) : null,
      slot: global ? globals.length : -1,
    };
    if (global) globals.push(sym);
    if (boxed) {
      const block = binding.scope.block;
      const list = hoist.get(block) ?? [];
      list.push(sym);
      hoist.set(block, list);
    }
    symbols.set(binding, sym);
    return sym;
  }
  let outer = top;
  const stack = [];
  traverse(ast, {
    ClassExpression: {
      enter(p) {
        const parent = p.parent;
        if (parent.type !== 'VariableDeclarator' || parent.id.type !== 'Identifier')
          throw Error('Expected named class binding');
        const cls = {
          node: p.node,
          id: classes.size,
          name: parent.id,
          methods: new Map(),
          fields: [],
          ctor: null,
        };
        classes.set(p.node, cls);
        for (const member of p.node.body.body) {
          if (member.kind === 'constructor') cls.ctor = member;
          else if (member.type.endsWith('Property')) cls.fields.push(member);
          else if (member.type === 'ClassPrivateMethod' && member.kind === 'method')
            cls.methods.set(member.key.id.name, member);
        }
        stack.push(cls);
      },
      exit() {
        stack.pop();
      },
    },
    Function: {
      enter(p) {
        outer = describe(p.node, outer, stack.at(-1), p.parent);
        scopes.set(p.node, outer);
      },
      exit() {
        outer = outer.outer;
      },
    },
    PrivateName(p) {
      const cls = stack.at(-1);
      if (!cls) throw Error('Private name outside class');
      privateIds.set(p.node, cls);
    },
  });
  traverse(ast, {
    Function: {
      enter(p) {
        outer = functions.get(p.node);
      },
      exit() {
        outer = outer.outer;
      },
    },
    ThisExpression() {
      for (let f = outer; f?.node.type === 'ArrowFunctionExpression'; f = f.outer)
        f.receiver = true;
    },
    Identifier(p) {
      if (p.parent.type === 'PrivateName') return;
      let binding = p.scope.getBinding(p.node.name);
      if (!binding) return;
      if (binding.path.isClassExpression()) {
        const cls = classes.get(binding.path.node);
        binding = binding.scope.parent.getBinding(cls.name.name);
      }
      const sym = symbols.get(binding) ?? declaration(binding);
      names.set(p.node, sym);
      if (sym.global || sym.owner === outer || p.node === binding.identifier) return;
      const ref =
        p.isReferencedIdentifier() ||
        (p.isBindingIdentifier() && p.parentPath.isAssignmentExpression());
      if (!ref) return;
      // 即使中间的箭头自身不读变量，它也得传递给更深一层的闭包。
      for (let f = outer; f && f !== sym.owner; f = f.outer)
        if (!f.captures.includes(sym)) f.captures.push(sym);
    },
  });
  // 只有声明所在函数直接调用，且从不作为值传递的函数，不需要堆身份。
  // 递归、跨作用域、可选调用及可重新赋值的绑定不满足这个条件。
  for (const [binding, sym] of symbols) {
    if (sym.global || sym.mutable || !binding.referencePaths.length) continue;
    const node = binding.path.node;
    const fn =
      sym.fn ??
      (node.type === 'VariableDeclarator' &&
      node.id.type === 'Identifier' &&
      node.init?.type === 'ArrowFunctionExpression'
        ? functions.get(node.init)
        : undefined);
    if (!fn) continue;
    if (
      !binding.referencePaths.every(
        p =>
          p.parent.type === 'CallExpression' &&
          p.parent.callee === p.node &&
          p.getFunctionParent()?.node === sym.owner.node,
      )
    )
      continue;
    sym.direct = fn;
    fn.local = true;
    sym.boxed = false;
  }
  const captured = new Set([...functions.values()].flatMap(f => f.captures));
  for (const [block, list] of hoist) {
    for (const sym of list) if (!captured.has(sym) && !sym.fn) sym.boxed = false;
    hoist.set(
      block,
      list.filter(sym => sym.boxed),
    );
  }
  // 函数声明在所属块的首行建立闭包。即使源码中的引用在声明之后，
  // 此刻同作用域的局部常量还没有初始化，需要先为其保留槽位。
  for (const f of functions.values()) {
    if (f.node.type !== 'FunctionDeclaration') continue;
    for (const sym of f.captures) {
      if (sym.boxed || sym.owner !== f.outer) continue;
      const block = sym.owner.node;
      const list = hoist.get(block) ?? [];
      list.push(sym);
      sym.boxed = true;
      hoist.set(block, list);
    }
  }
  nameSymbols({ classes, functions, top }, symbols.values());
  const entry = globals.find(s => s.name === 'kernel');
  if (!entry?.fn) throw Error('Missing kernel(input) function');
  return { names, privateIds, functions, classes, hoist, globals, top, entry };
}
