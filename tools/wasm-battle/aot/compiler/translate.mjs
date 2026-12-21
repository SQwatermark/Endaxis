import { parseModule } from './generators.mjs';
import { analyze } from './bindings.mjs';
import { Expressions, local, quoted } from './expressions.mjs';
import { Layouts } from './layouts.mjs';
import { NativeMethods } from './methods.mjs';
import { moduleAt } from './symbols.mjs';

function letters() {
  const ranges = [];
  let start;
  for (let i = 0; i <= 0x10ffff; i++) {
    if (/\p{L}/u.test(String.fromCodePoint(i))) start ??= i;
    else if (start !== undefined) {
      ranges.push(`(${start},${i - 1})`);
      start = undefined;
    }
  }
  return `pub fn unicode_letter(c:char)->bool{
    const RANGES:&[(u32,u32)]=&[${ranges.join(',')}];
    let n=c as u32;
    RANGES.get(RANGES.partition_point(|&(_,end)|end<n)).is_some_and(|&(start,_)|start<=n)
  }`;
}

class Translator extends Expressions {
  constructor(info, code, options) {
    super();
    this.info = info;
    this.code = code;
    this.strings = new Map([['', 0]]);
    this.literals = [''];
    this.ids = 0;
    this.extra = [];
    this.fn = info.top;
    this.layouts = new Layouts(this, options?.types);
    this.native = new NativeMethods(this, options);
  }
  label() {
    return "'l" + this.ids++;
  }
  fail(n, reason = 'Unsupported syntax') {
    throw Error(
      `${reason} (${n.type}, kernel.mjs:${n.loc?.start.line}): ${this.code.slice(n.start, n.end).slice(0, 150)}`,
    );
  }
  assignName(sym, value, declare = false) {
    if (sym.global) return `h.set_global(globals::${sym.rustName.toUpperCase()},${value});`;
    if (sym.boxed) return `h.store(${local(sym)},${value});`;
    return `${declare ? (sym.mutable ? 'let mut ' : 'let ') : ''}${local(sym)}=${value};`;
  }
  bind(n, expr) {
    if (n.type === 'Identifier') return this.assignName(this.sym(n), expr, true);
    const a = 'p' + this.ids++;
    if (n.type === 'AssignmentPattern')
      return (
        `let ${a}=${expr};\n` + this.bind(n.left, `if ${a}==V::U{${this.expr(n.right)}}else{${a}}`)
      );
    if (n.type === 'ArrayPattern') {
      const entries = n.elements.map((e, i) => {
        if (!e) return '';
        if (e.type === 'RestElement') this.fail(e, 'Array rest pattern');
        return this.bind(e, `h.get(${a},V::num(${i}.))?`);
      });
      return `let ${a}=${expr};\n${entries.join('\n')}`;
    }
    if (n.type === 'ObjectPattern') {
      const keys = [];
      const entries = n.properties.map(p => {
        if (p.type === 'RestElement')
          return this.bind(p.argument, `h.rest(${a},&[${keys.join(',')}])?`);
        if (p.computed) this.fail(p, 'Computed destructuring');
        const key = this.key(p.key, false);
        keys.push(key);
        return this.bind(p.value, this.field(a, key));
      });
      return `let ${a}=${expr};\n${entries.join('\n')}`;
    }
    this.fail(n, 'Invalid pattern');
  }
  slots(n) {
    const declaration = n.type === 'ForStatement' ? 'let mut' : 'let';
    return (this.info.hoist.get(n) ?? [])
      .map(s => `${declaration} ${local(s)}=h.boxed(V::U);`)
      .join('\n');
  }
  initializeClass(n) {
    const cls = this.info.classes.get(n);
    const derived = n.superClass ? this.expr(n.superClass) : 'V::NULL';
    const id = this.sym(cls.name);
    const constructor = cls.ctor ? this.closure(cls.ctor) : `h.function(ctor${cls.id},&[],V::HOLE)`;
    const body = [this.assignName(id, `h.class(${derived},${constructor},${cls.layout})`, true)];
    for (const m of n.body.body) {
      if (m === cls.ctor) continue;
      const stat = this.read(id),
        key = this.key(m.key, m.computed);
      if (m.type.endsWith('Property')) {
        if (m.static)
          body.push(`h.define(${stat},${key},${m.value ? this.expr(m.value) : 'V::U'});`);
        continue;
      }
      const owner = m.static ? stat : `h.prototype(${stat})`;
      body.push(`h.method(${owner},${key},${this.closure(m)},"${m.kind}");`);
    }
    if (!cls.ctor) {
      const parent = n.superClass ? `h.call(${derived},s,args)?;` : '';
      this.extra.push(`fn ctor${cls.id}(h:&Heap,_f:V,s:V,args:&[V])->R{
        ${parent}
        ${this.fields(cls)}
        Ok(V::U)
      }`);
    }
    return body.join('\n');
  }
  fields(cls) {
    return cls.fields
      .filter(p => !p.static)
      .map(
        p =>
          `h.write_fixed(s,${cls.offsets.get(this.key(p.key, p.computed))},${this.native.engine?.initializer(cls, p) ?? (p.value ? this.expr(p.value) : 'V::U')});`,
      )
      .join('\n');
  }
  block(n) {
    const body = [this.slots(n)];
    for (const fn of n.body)
      if (fn.type === 'FunctionDeclaration') body.push(this.bind(fn.id, this.closure(fn)));
    for (const child of n.body)
      if (child.type !== 'FunctionDeclaration') body.push(this.statement(child));
    return body.join('\n');
  }
  ret(value) {
    return `return Ok(${this.inTry ? `Some(${value})` : value});`;
  }
  attempt(n) {
    const prev = this.inTry;
    const section = (block, pre = '') => {
      this.inTry = true;
      const body = this.block(block);
      this.inTry = prev;
      return `(||->Result<Option<V>,V>{${pre}\n${body}\nOk(None)})()`;
    };
    let result = section(n.block);
    if (n.handler) {
      const c = n.handler;
      const bind = this.slots(c) + (c.param ? this.bind(c.param, 'caught') : '');
      result = `match ${result}{Err(caught)=>${section(c.body, bind)},value=>value}`;
    }
    return `{let outcome=${result};\n${n.finalizer ? this.statement(n.finalizer) : ''}
    if let Some(ret)=outcome?{${this.ret('ret')}}}`;
  }
  switchBlock(n) {
    const prev = this.exit,
      label = this.label();
    this.exit = label;
    const arms = [],
      tests = [];
    const matchStrings = n.cases.every(c => !c.test || c.test.type === 'StringLiteral');
    for (const branch of n.cases) {
      if (branch !== n.cases.at(-1)) {
        if (!branch.test) this.fail(branch, 'Default must be last');
        let tail = branch.consequent.at(-1);
        while (tail?.type === 'BlockStatement') tail = tail.body.at(-1);
        if (
          branch.consequent.length &&
          !['ReturnStatement', 'ThrowStatement', 'BreakStatement', 'ContinueStatement'].includes(
            tail?.type,
          )
        )
          this.fail(branch, 'Switch fallthrough');
      }
      if (branch.test)
        tests.push(
          matchStrings ? this.textValue(branch.test.value) : `h.eq(key,${this.expr(branch.test)})`,
        );
      if (!branch.consequent.length) continue;
      if (!branch.test && tests.length) this.fail(branch, 'Grouped default');
      const body = branch.consequent.map(x => this.statement(x));
      if (matchStrings) arms.push(`${tests.length ? tests.join('|') : '_'}=>{${body.join('\n')}}`);
      else
        arms.push(
          `${tests.length ? 'if ' + tests.join('||') : ''}{${body.join('\n')}\nbreak ${label};}`,
        );
      tests.length = 0;
    }
    this.exit = prev;
    if (matchStrings) {
      if (n.cases.at(-1)?.test || !n.cases.at(-1)?.consequent.length) arms.push('_=>{}');
      return `${label}:{match ${this.expr(n.discriminant)}{${arms.join(',\n')}}}`;
    }
    return `${label}:{let key=${this.expr(n.discriminant)};\n${arms.join('\n')}}`;
  }
  loop(n) {
    const prev = this.exit,
      step = this.step;
    const end = (this.exit = this.label()),
      next = (this.step = this.label());
    let setup = '',
      begin = 'loop',
      each = '',
      update = '';
    if (n.type === 'ForOfStatement' || n.type === 'ForInStatement') {
      const iterable =
        n.type === 'ForOfStatement' ? this.expr(n.right) : `h.keys(${this.expr(n.right)})?`;
      setup += `let mut cursor=h.local_iter(${iterable})?;`;
      const binding = n.left.declarations?.[0]?.id;
      if (!binding) this.fail(n);
      each = this.slots(n);
      if (
        binding.type === 'ArrayPattern' &&
        binding.elements.length === 2 &&
        binding.elements.every(element => !element || element.type === 'Identifier')
      ) {
        begin = 'while let Some((key,value))=h.local_pair(&mut cursor)?';
        const [key, value] = binding.elements;
        if (key) each += this.bind(key, 'key');
        if (value) each += this.bind(value, 'value');
      } else {
        begin = 'while let Some(item)=h.local_next(&mut cursor)?';
        each += this.bind(binding, 'item');
      }
    } else {
      setup = this.slots(n);
      if (n.init) setup += this.statement(n.init);
      if (n.test && !(n.test.type === 'BooleanLiteral' && n.test.value))
        begin = `while ${this.condition(n.test)}`;
      // for (let i=...; ...; i++) 的更新表达式写到下一轮的新绑定。
      // 已交给回调的这一轮变量仍然指向更新之前的值。
      if (n.init?.kind === 'let') {
        const fork = (this.info.hoist.get(n) ?? [])
          .map(s => `${local(s)}=h.boxed(h.unbox(${local(s)}));`)
          .join('\n');
        setup += fork;
        update = fork;
      }
      if (n.update) update += `let _=${this.expr(n.update)};`;
    }
    const body = this.statement(n.body);
    this.exit = prev;
    this.step = step;
    return `{${setup}\n${end}: ${begin}{${each}\n${next}:{${body}}\n${update}}}`;
  }
  statement(n) {
    switch (n.type) {
      case 'BlockStatement':
        return '{' + this.block(n) + '}';
      case 'VariableDeclaration':
        return n.declarations
          .map(d =>
            d.init?.type === 'ClassExpression'
              ? this.initializeClass(d.init)
              : this.bind(d.id, d.init ? this.expr(d.init) : 'V::U'),
          )
          .join('\n');
      case 'ExpressionStatement': {
        const content = `let _=${this.expr(n.expression)};`;
        if (n.expression.callee?.type === 'Super')
          return content + this.fields(this.fn.parentClass);
        return content;
      }
      case 'IfStatement':
        return `if ${this.condition(n.test)}{${this.statement(n.consequent)}}${n.alternate ? 'else{' + this.statement(n.alternate) + '}' : ''}`;
      case 'ReturnStatement':
        return this.ret(n.argument ? this.expr(n.argument) : 'V::U');
      case 'ThrowStatement':
        return `return Err(${this.expr(n.argument)});`;
      case 'TryStatement':
        return this.attempt(n);
      case 'SwitchStatement':
        return this.switchBlock(n);
      case 'BreakStatement':
        if (n.label || !this.exit) this.fail(n);
        return `break ${this.exit};`;
      case 'ContinueStatement':
        if (n.label || !this.step) this.fail(n);
        return `break ${this.step};`;
      case 'ForStatement':
      case 'WhileStatement':
      case 'ForOfStatement':
      case 'ForInStatement':
        return this.loop(n);
      case 'ExportNamedDeclaration':
        if (n.declaration || n.specifiers.length !== 1 || n.specifiers[0].local.name !== 'kernel')
          this.fail(n);
        return '';
      default:
        this.fail(n);
    }
  }
  function(f) {
    const n = f.node;
    this.fn = f;
    if (n.async || n.generator) this.fail(n);
    const native = this.native.method(f);
    if (native) return `fn ${f.rustName}(h:&Heap,_closure:V,s:V,args:&[V])->R{${native}}`;
    const stack = f.local || f.visitor;
    const wrapper = f.visitor
      ? `fn ${f.rustName}(h:&Heap,closure:V,s:V,args:&[V])->R{
      ${f.visitor}(h,&[${f.captures.map((_, i) => `h.capture(closure,${i})`).join(',')}],s,args)
    }`
      : '';
    const body = [
      `// kernel.mjs:${n.loc.start.line} ${f.name ?? ''}`,
      wrapper,
      `fn ${f.visitor ?? f.rustName}(h:&Heap,closure:${stack ? '&[V]' : 'V'},s:V,args:&[V])->R{`,
      ...f.captures.map(
        (sym, i) => `let ${local(sym)}=${stack ? `closure[${i}]` : `h.capture(closure,${i})`};`,
      ),
      this.slots(n),
    ];
    if (n.type === 'FunctionExpression' && n.id) body.push(this.bind(n.id, 'closure'));
    n.params.forEach((p, i) => {
      body.push(
        p.type === 'RestElement'
          ? this.bind(p.argument, `h.array(args.get(${i}..).unwrap_or_default().to_vec())`)
          : this.bind(p, `arg(args,${i})`),
      );
    });
    if (n.kind === 'constructor' && !f.parentClass.node.superClass)
      body.push(this.fields(f.parentClass));
    if (n.body.type === 'BlockStatement') {
      body.push(this.block(n.body));
      if (n.kind === 'constructor') body.push(this.native.engine?.bind(f) ?? '');
      body.push('Ok(V::U)');
    } else body.push(`Ok(${this.expr(n.body)})`);
    body.push('}');
    return body.join('\n');
  }
  generate() {
    const { top, entry, functions, globals } = this.info;
    const init = this.block(top.node);
    const files = new Map();
    for (const f of [...functions.values()].slice(1)) {
      const source = (f.source = f.outer === top ? moduleAt(this.code, f.node) : f.outer.source);
      const file = source.replace(/\.ts$/, '.rs');
      const items = files.get(file) ?? [`// Generated from ${source}`];
      items.push(this.function(f));
      files.set(file, items);
    }
    const output = [...files.keys()].map(file => `include!("rust/${file}");`);
    this.files = new Map([...files].map(([name, rows]) => [name, rows.join('\n') + '\n']));
    const bindings = this.native.emit();
    return `// Generated by tools/wasm-battle/aot/build.mjs
#![allow(unused,unreachable_code,unused_braces,unused_parens,clippy::all)]
use super::*;
pub const GLOBAL_COUNT:usize=${globals.length};
mod globals{${globals.map(s => `pub const ${s.rustName.toUpperCase()}:usize=${s.slot};`).join('\n')}}
mod labels{use super::V;
${[...this.labels.values()].map(({ name, value }) => `pub const ${name}:V=${value};`).join('\n')}}
${bindings}
${this.layouts.emit()}
pub const STRINGS:&[&str]=&[${[...this.strings.keys()].map(quoted).join(',\n')}];
${letters()}
pub(crate) type Session=${this.native.engine ? 'sessions::Session' : 'super::driver::Translated'};
pub(crate) fn initialize(h:&Heap,input:V,batch_frames:u32)->Result<Session,V>{
  let s=V::U;
  ${init}
  ${this.native.engine ? 'Session::new(h,input,batch_frames)' : `${entry.fn.rustName}(h,V::U,V::U,&[input,V::num(batch_frames as f64)]).map(super::driver::Translated)`}
}
${this.extra.join('\n')}
${output.join('\n')}
`;
  }
}

export function translate(code, options) {
  const info = analyze(parseModule(code));
  const generator = new Translator(info, code, options);
  const rust = generator.generate();
  return {
    rust,
    files: generator.files,
    functions: info.functions.size - 1,
    classes: info.classes.size,
    literals: generator.strings.size,
    layouts: generator.layouts.rows.length - 1,
    specialized: generator.layouts.specialized,
    nativeBindings: generator.native.replacements,
  };
}
