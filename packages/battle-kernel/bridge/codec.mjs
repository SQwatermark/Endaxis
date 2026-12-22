import { records, unions } from './schema.mjs';

// 以 Rust 导出的字段和枚举顺序写入。拒绝漏填字段及隐式浮点截断。
const encode = {};
for (const [key, max, min] of [
  ['usize', 4294967295, 0],
  ['u32', 4294967295, 0],
  ['i32', 2147483647, -2147483648],
]) {
  encode[key] = (out, value) => {
    if (!Number.isInteger(value) || value > max || value < min)
      throw Error('Invalid ' + key + ' ' + value);
    out.push(value);
  };
}
encode.f64 = (out, n) => {
  if (!Number.isFinite(n)) throw Error('Invalid operand ' + n);
  out.push(n);
};
encode.bool = (out, n) => {
  if (typeof n !== 'boolean') throw Error('Invalid flag ' + n);
  out.push(+n);
};
function fields(def) {
  const pairs = Object.entries(def).map(([name, type]) => {
    const optional = type.startsWith('?');
    if (optional) type = type.slice(1);
    if (type.startsWith('@')) type = type.slice(1);
    const array = type.startsWith('['),
      item = array ? type.slice(1, -1) : type;
    return { name, optional, array, item };
  });
  return (out, obj) => {
    for (const { name, optional, array, item } of pairs) {
      const v = obj[name];
      if (optional) {
        encode.bool(out, v !== undefined);
        if (v === undefined) continue;
      }
      if (v === undefined) throw Error('Missing ' + name + ' on ' + (obj.kind ?? Object.keys(obj)));
      try {
        if (array) {
          encode.usize(out, v.length);
          for (const x of v) encode[item](out, x);
        } else encode[item](out, v);
      } catch (error) {
        error.message = (obj.kind ?? '') + '.' + name + ' ' + error.message;
        throw error;
      }
    }
  };
}
for (const [name, struct] of Object.entries(records)) encode[name] = fields(struct);
for (const [name, options] of Object.entries(unions)) {
  const codes = new Map(Object.entries(options).map(([k, s], i) => [k, [i, fields(s)]]));
  encode[name] = (out, v) => {
    const entry = codes.get(v.kind);
    if (!entry) throw Error('Invalid ' + name + ' ' + v.kind);
    out.push(entry[0]);
    entry[1](out, v);
  };
}
export function encodeBattle(program) {
  const data = [];
  encode.Program(data, program);
  return Float64Array.from(data);
}

export function encodeTimeline(timeline) {
  const data = [];
  encode.InputTimeline(data, timeline);
  return Float64Array.from(data);
}
