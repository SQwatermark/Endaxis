/**
 * 符号名沿用原函数、方法和局部量。作用域内同名才附加编号，
 * 不把整包的遍历位置当成业务身份。
 */
export function snake(name) {
  return name
    .replace(/([A-Z]+)([A-Z][a-z])/g, '$1_$2')
    .replace(/([a-z0-9])([A-Z])/g, '$1_$2')
    .replace(/[^0-9a-zA-Z]+/g, '_')
    .replace(/^_|_$/g, '')
    .toLowerCase();
}

export function uniqueNames(reserved = []) {
  const used = new Set(reserved);
  return stem => {
    let name = stem;
    for (let i = 2; used.has(name); i++) name = stem + '_' + i;
    used.add(name);
    return name;
  };
}

export function nameSymbols({ classes, functions, top }, symbols) {
  const className = uniqueNames();
  for (const cls of classes.values()) cls.rustName = className(snake(cls.name.name));
  const functionName = uniqueNames(['initialize', 'candidate_layouts', 'unicode_letter', 'arg']);
  const locals = new Map();
  for (const sym of symbols) {
    const bind = locals.get(sym.owner) ?? [];
    bind.push(sym);
    locals.set(sym.owner, bind);
  }
  for (const f of functions.values()) {
    const name = uniqueNames(f.captures.map(sym => sym.rustName));
    for (const sym of locals.get(f) ?? []) sym.rustName = name('v_' + snake(sym.name));
    if (f === top) continue;
    const base = f.node.type.startsWith('Class')
      ? f.parentClass.rustName + '_'
      : f.outer !== top
        ? f.outer.rustName + '_'
        : '';
    const suffix = snake(f.name) || 'callback';
    f.rustName = functionName(base + suffix);
  }
}

export function moduleAt(code, node) {
  const at = code.lastIndexOf('\n// ', node.start);
  const start = at < 0 ? 0 : at + 1;
  const source = code.slice(start + 3, code.indexOf('\n', start));
  if (!/^(?:src|tools|packages)\/[\w./-]+\.ts$/.test(source) || source.includes('..'))
    throw Error('Cannot identify module at kernel.mjs:' + node.loc.start.line);
  return source;
}
