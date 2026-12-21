import { snake, moduleAt } from './symbols.mjs';

function words(spec) {
  if (!spec) return [];
  return Array.isArray(spec) ? spec : spec.trim().split(/\s+/).filter(Boolean);
}

function identifier(name) {
  const result = snake(name);
  if (!result || /^\d/.test(result)) throw Error('Invalid Rust binding ' + name);
  if (['crate', 'super', 'self'].includes(result)) return result + '_';
  return /^(?:as|async|await|box|break|const|continue|dyn|else|enum|extern|false|fn|for|if|impl|in|let|loop|match|mod|move|mut|pub|ref|return|static|struct|trait|true|type|unsafe|use|where|while|yield)$/.test(
    result,
  )
    ? 'r#' + result
    : result;
}

function one(items, label) {
  if (items.length !== 1)
    throw Error('Expected one native binding for ' + label + ', found ' + items.length);
  return items[0];
}

/**
 * 将适配器声明的字段、方法和顶层函数解析到同一批 Rust 符号。
 * 类私有字段与静态调用在此确定偏移和函数，只有结构接口需要按实际接收者分派。
 */
export class NativePorts {
  constructor(emitter) {
    this.emitter = emitter;
  }

  adapterClass(name, { source, slots, methods, construct }) {
    const e = this.emitter;
    const cls = one(
      [...e.info.classes.values()].filter(
        c => c.name.name === name && (!source || moduleAt(e.code, c.node) === source),
      ),
      name,
    );
    const key = field => e.literal(field.startsWith('#') ? `\0${cls.id}.${field.slice(1)}` : field);
    const offsets = words(slots).map(field => {
      const offset = cls.offsets.get(key(field));
      if (offset === undefined) e.fail(cls.node, 'Missing native field ' + name + '.' + field);
      return `pub const ${snake(field).toUpperCase()}:usize=${offset};`;
    });
    const calls = words(methods).map(field => {
      const member = cls.instanceMethods.get(key(field));
      const f = e.info.functions.get(member);
      if (!f || f.captures.length || f.local || member.static)
        e.fail(cls.node, 'Missing native method ' + name + '.' + field);
      return `#[inline] pub fn ${identifier(field)}(h:&Heap,o:V,args:&[V])->R {
        ${f.rustName}(h,V::U,o,args)
      }`;
    });
    return `pub mod ${identifier(name)} { use super::*;
      pub const LAYOUT:u16=${cls.layout};
      ${construct ? `pub fn new(h:&Heap,args:&[V])->R{h.construct(${e.read(e.sym(cls.name))},args)}` : ''}
      ${offsets.join('\n')}
      ${calls.join('\n')}
    }`;
  }

  // 适配器构造的记录和同名同序的 TS 字面量共用布局。Rust 参数在编译时固定。
  record(name, fields) {
    const names = words(fields);
    if (new Set(names).size !== names.length) throw Error('Duplicate record field in ' + name);
    const layout = this.emitter.layouts.record(names.map(field => this.emitter.literal(field)));
    const args = names.map(identifier);
    return `#[inline] pub fn ${identifier(name)}(h:&Heap,${args.map(k => k + ':V').join(',')})->V {
      h.record(${layout}, &[${args.join(',')}])
    }`;
  }

  emit(name, { read, write, call, keys, classes = {}, records = {}, functions } = {}) {
    if (!/^[a-z][a-z0-9_]*$/.test(name)) throw Error('Invalid adapter name ' + name);
    const e = this.emitter;
    const access = (kind, list, resolve) => {
      const items = words(list).map(
        k => `pub(crate) use super::super::${resolve(k)} as ${identifier(k)};`,
      );
      return `pub mod ${kind} { ${items.join('\n')} }`;
    };
    const top = words(functions).map(key => {
      const f = one(
        [...e.info.functions.values()].filter(
          x => x.outer === e.info.top && x.name === key && x.node.type === 'FunctionDeclaration',
        ),
        key,
      );
      if (f.captures.length || f.local)
        e.fail(f.node, 'Expected statically callable function ' + key);
      return `#[inline] pub fn ${identifier(key)}(h:&Heap,args:&[V])->R { super::${f.rustName}(h,V::U,V::U,args) }`;
    });
    return `#[path="../aot/native/adapters/${name}.rs"] mod ${name};
    mod ${name}_ports {
      use super::*;
      ${access('read', read, k => e.layouts.reader(e.literal(k)))}
      ${access('write', write, k => e.layouts.writer(e.literal(k)))}
      ${access('call', call, k => e.layouts.resolver(k, true))}
      pub mod rows {use super::*;
        ${Object.entries(records)
          .map(([key, names]) => this.record(key, names))
          .join('\n')}
      }
      pub mod keys { use super::V;
        ${words(keys)
          .map(k => `pub const ${snake(k).toUpperCase()}:V=${e.literal(k)};`)
          .join('\n')}
      }
      ${Object.entries(classes)
        .map(([key, value]) => this.adapterClass(key, value))
        .join('\n')}
      ${top.join('\n')}
    }`;
  }
}
