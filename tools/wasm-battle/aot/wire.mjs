// 仅在配套的本地内核与宿主之间使用，格式见 native/wire.rs。
// 字符串和容器首次出现时依序编号。先登记容器，再按编号写内容，环和深图都不需要递归。
const UNDEFINED = 0,
  NULL = 1,
  FALSE = 2,
  TRUE = 3,
  HOLE = 4,
  DOUBLE = 5,
  UINT = 6;
const STRING = 7,
  OBJECT = 8,
  DICTIONARY = 9,
  ARRAY = 10,
  MAP = 11,
  SET = 12,
  REF = 13,
  WITH_DEFINITIONS = 14;
const SMALL = 16,
  SHORT_REF = 128;
const utf8 = new TextEncoder();
const text = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });

const libraries = new WeakMap();

// 只缓存定义仓库正式发布的不可变目录。方案数据的引用可以指进定义段，反向依赖不存在。
// 每条消息仍自包含，内核无须先接收上一条消息，也不在会话间复用可变状态。
function library(definitions) {
  if (!Object.isFrozen(definitions)) throw TypeError('Expected a published definition library');
  let section = libraries.get(definitions);
  if (!section) {
    section = encodeGraph(definitions);
    libraries.set(definitions, section);
  }
  return section;
}

export function encode(root, definitions) {
  const prefix = definitions && library(definitions);
  const { bytes } = encodeGraph(root, prefix?.ids);
  if (!prefix) return bytes;
  const packet = new Uint8Array(1 + prefix.bytes.length + bytes.length);
  packet[0] = WITH_DEFINITIONS;
  packet.set(prefix.bytes, 1);
  packet.set(bytes, 1 + prefix.bytes.length);
  return packet;
}

function encodeGraph(root, previous) {
  const ids = new Map();
  const offset = previous?.size ?? 0;
  const values = [];
  const layouts = new Map();
  let nextLayout = 0;
  let bytes = new Uint8Array(256);
  let view = new DataView(bytes.buffer);
  let pos = 0;
  function ensure(n) {
    if (pos + n <= bytes.length) return;
    const grown = new Uint8Array(Math.max(bytes.length * 2, pos + n));
    grown.set(bytes);
    bytes = grown;
    view = new DataView(bytes.buffer);
  }
  function uint(n) {
    ensure(5);
    while (n >= 128) {
      bytes[pos++] = 128 | (n & 127);
      n >>>= 7;
    }
    bytes[pos++] = n;
  }
  // 偶数写出全部字段名，奇数复用已登记的字段顺序。缓存未命中只会多写一次字段名。
  function header(keys) {
    let byLength = layouts.get(keys[0]);
    if (!byLength) layouts.set(keys[0], (byLength = []));
    const previous = byLength[keys.length];
    if (previous) {
      let i = 1;
      while (i < keys.length && keys[i] === previous.keys[i]) i++;
      if (i >= keys.length) {
        uint(previous.id * 2 + 1);
        return;
      }
    }
    byLength[keys.length] = { id: nextLayout++, keys };
    uint(keys.length * 2);
    for (let i = 0; i < keys.length; i++) write(keys[i]);
  }
  function write(value) {
    ensure(9);
    if (value === undefined) bytes[pos++] = UNDEFINED;
    else if (value === null) bytes[pos++] = NULL;
    else if (typeof value === 'boolean') bytes[pos++] = value ? TRUE : FALSE;
    else if (typeof value === 'number') {
      if (value === value >>> 0 && !Object.is(value, -0)) {
        if (value < SHORT_REF - SMALL) bytes[pos++] = SMALL + value;
        else {
          bytes[pos++] = UINT;
          uint(value);
        }
      } else {
        bytes[pos++] = DOUBLE;
        view.setFloat64(pos, value, true);
        pos += 8;
      }
    } else {
      const id = ids.get(value) ?? previous?.get(value);
      if (id !== undefined) {
        if (id < SHORT_REF) bytes[pos++] = SHORT_REF + id;
        else {
          bytes[pos++] = REF;
          uint(id);
        }
        return;
      }
      ids.set(value, offset + values.length);
      values.push(value);
      if (typeof value === 'string') {
        if (/[\uD800-\uDFFF]/u.test(value)) throw TypeError('Invalid Unicode in battle data');
        bytes[pos++] = STRING;
        ensure(4 + value.length * 3);
        const { written } = utf8.encodeInto(value, bytes.subarray(pos + 4));
        view.setUint32(pos, written, true);
        pos += written + 4;
      } else if (Array.isArray(value)) bytes[pos++] = ARRAY;
      else {
        const prototype = typeof value === 'object' ? Object.getPrototypeOf(value) : undefined;
        if (prototype === Object.prototype) bytes[pos++] = OBJECT;
        else if (prototype === null) bytes[pos++] = DICTIONARY;
        else if (value instanceof Map) bytes[pos++] = MAP;
        else if (value instanceof Set) bytes[pos++] = SET;
        else
          throw TypeError(
            'Battle data must contain only plain records, arrays, maps, sets and primitives',
          );
      }
    }
  }
  write(root);
  for (const value of values) {
    if (typeof value === 'string') continue;
    if (Array.isArray(value)) {
      uint(value.length);
      for (let i = 0; i < value.length; i++) {
        if (Object.hasOwn(value, i)) write(value[i]);
        else {
          ensure(1);
          bytes[pos++] = HOLE;
        }
      }
    } else if (value instanceof Map) {
      uint(value.size);
      for (const [key, item] of value) {
        write(key);
        write(item);
      }
    } else if (value instanceof Set) {
      uint(value.size);
      for (const item of value) write(item);
    } else {
      const keys = Object.keys(value);
      header(keys);
      for (let i = 0; i < keys.length; i++) write(value[keys[i]]);
    }
  }
  return { bytes: bytes.subarray(0, pos), ids };
}

export function decode(bytes) {
  const values = [];
  const layouts = [];
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let pos = 0;
  function uint() {
    let result = 0;
    for (let shift = 0; shift <= 28; shift += 7) {
      const b = view.getUint8(pos++);
      if (shift === 28 && b > 15) throw RangeError('Invalid battle data length');
      result |= (b & 127) << shift;
      if (b < 128) return result >>> 0;
    }
  }
  function read() {
    const tag = view.getUint8(pos++);
    if (tag === REF || tag >= SHORT_REF) {
      const id = tag === REF ? uint() : tag - SHORT_REF;
      if (id >= values.length) throw RangeError('Invalid battle data reference');
      return values[id];
    }
    if (tag >= SMALL) return tag - SMALL;
    let value;
    switch (tag) {
      case UNDEFINED:
        return undefined;
      case NULL:
        return null;
      case FALSE:
        return false;
      case TRUE:
        return true;
      case UINT:
        return uint();
      case DOUBLE:
        pos += 8;
        return view.getFloat64(pos - 8, true);
      case STRING: {
        const n = view.getUint32(pos, true);
        pos += 4;
        if (pos + n > bytes.length) throw RangeError('Truncated battle data string');
        value = text.decode(bytes.subarray(pos, pos + n));
        pos += n;
        break;
      }
      case ARRAY:
        value = [];
        break;
      case MAP:
        value = new Map();
        break;
      case SET:
        value = new Set();
        break;
      case OBJECT:
        value = {};
        break;
      case DICTIONARY:
        value = Object.create(null);
        break;
      default:
        throw TypeError('Unknown battle data tag ' + tag);
    }
    values.push(value);
    return value;
  }
  function fields(code) {
    if (code & 1) {
      const keys = layouts[code >>> 1];
      if (!keys) throw RangeError('Invalid battle data key layout');
      return keys;
    }
    if (code > bytes.length - pos) throw RangeError('Truncated battle data record');
    const keys = new Array(code >>> 1);
    for (let i = 0; i < keys.length; i++) {
      const key = read();
      if (typeof key !== 'string') throw TypeError('Invalid battle data key');
      keys[i] = key;
    }
    if (new Set(keys).size !== keys.length) throw TypeError('Repeated battle data key');
    layouts.push(keys);
    return keys;
  }
  function graph() {
    const start = values.length;
    const root = read();
    for (let item = start; item < values.length; item++) {
      const value = values[item];
      if (typeof value === 'string') continue;
      const n = uint();
      if (Array.isArray(value)) {
        if (n > bytes.length - pos) throw RangeError('Truncated battle data array');
        value.length = n;
        for (let i = 0; i < n; i++) {
          if (bytes[pos] === HOLE) pos++;
          else value[i] = read();
        }
      } else if (value instanceof Map) {
        for (let i = 0; i < n; i++) value.set(read(), read());
      } else if (value instanceof Set) {
        for (let i = 0; i < n; i++) value.add(read());
      } else {
        const keys = fields(n);
        for (let i = 0; i < keys.length; i++) {
          const key = keys[i];
          if (key === '__proto__')
            Object.defineProperty(value, key, {
              value: read(),
              enumerable: true,
              writable: true,
              configurable: true,
            });
          else value[key] = read();
        }
      }
    }
    return root;
  }
  if (bytes[0] === WITH_DEFINITIONS) {
    pos++;
    graph();
    layouts.length = 0;
  }
  const root = graph();
  if (pos !== bytes.length) throw RangeError('Trailing battle data');
  return root;
}

/** 会话常驻一个实例。Wasm 可能在任一调用中扩容，视图只在调用完成后创建。 */
export function openKernel(module, input, definitions) {
  const m = new WebAssembly.Instance(module).exports;
  function invoke(method, value, catalog) {
    const buffer = encode(value, catalog);
    const target = m.alloc_input(buffer.length) >>> 0;
    new Uint8Array(m.memory.buffer, target, buffer.length).set(buffer);
    const address = method() >>> 0;
    const size = m.output_len() >>> 0;
    const failed = m.failed();
    const result = size ? decode(new Uint8Array(m.memory.buffer, address, size)) : undefined;
    if (failed) throw Error(result?.message ?? String(result));
    return result;
  }
  invoke(m.initialize, input, definitions);
  return command => invoke(m.dispatch, command);
}
