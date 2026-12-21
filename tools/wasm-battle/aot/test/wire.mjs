import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { decode, encode } from '../wire.mjs';

describe('战斗数据的二进制传输', () => {
  it('按发布版本复用定义段，保留跨段引用并独立解码每场战斗', () => {
    const make = id => {
      const nested = { id, level: 3 };
      const entry = { nested, map: new Map([[nested, id]]) };
      entry.self = entry;
      return Object.freeze({ entry });
    };
    const first = make(17);
    const send = (definitions, level) => {
      const { entry } = definitions;
      return decode(encode({ entry, nested: entry.nested, local: { id: 17, level } }, definitions));
    };
    const a = send(first, 3);
    assert.notEqual(a.local, a.nested);
    assert.equal(a.entry.nested, a.nested);
    assert.equal(a.entry.self, a.entry);
    assert.equal(a.entry.map.get(a.nested), 17);
    a.entry.nested.id = 99;
    const b = send(first, 4);
    assert.notEqual(a.nested, b.nested);
    assert.equal(b.nested.id, 17);
    assert.equal(b.local.level, 4);
    assert.equal(send(make(21), 5).nested.id, 21);
    assert.throws(() => encode({}, { entry: first.entry }), TypeError);
    const packet = encode(first.entry, first);
    assert.throws(() => decode(packet.subarray(0, packet.length - 1)), RangeError);
  });

  it('大量固定定义与本地对象共用长引用编号', () => {
    const entries = Array.from({ length: 420 }, (_, id) => ({ id }));
    const definitions = Object.freeze({ entries });
    const last = entries.at(-1);
    const local = { id: last.id };
    const a = decode(encode([last, local, definitions, local], definitions));
    assert.equal(a[0], a[2].entries.at(-1));
    assert.notEqual(a[0], a[1]);
    assert.equal(a[1], a[3]);
  });

  it('对象、Map 和 Set 之间保留共享引用、环和插入顺序', () => {
    const shared = { id: 17 };
    const other = { id: 17 };
    const root = { shared, other, items: [shared], map: new Map(), set: new Set() };
    root.map.set(shared, root).set(other, root.set).set(root.map, shared);
    root.set.add(root.map).add(shared).add(root.set);

    const copy = decode(encode(root));
    assert.notEqual(copy.shared, shared);
    assert.notEqual(copy.shared, copy.other);
    assert.equal(copy.items[0], copy.shared);
    assert.equal(copy.map.get(copy.shared), copy);
    assert.equal(copy.map.get(copy.other), copy.set);
    assert.equal(copy.map.get(copy.map), copy.shared);
    assert.equal([...copy.map.keys()][0], copy.shared);
    const items = [...copy.set];
    assert.equal(items[0], copy.map);
    assert.equal(items[1], copy.shared);
    assert.equal(items[2], copy.set);
  });

  it('字典保持空原型，普通记录的 __proto__ 是自有数据字段', () => {
    const dict = Object.create(null);
    dict.__proto__ = '值';
    const copy = decode(encode({ ['__proto__']: dict, constructor: dict }));
    assert.equal(Object.getPrototypeOf(copy), Object.prototype);
    assert.equal(Object.hasOwn(copy, '__proto__'), true);
    assert.equal(copy.__proto__, copy.constructor);
    assert.equal(Object.getPrototypeOf(copy.constructor), null);
    assert.equal(copy.constructor.__proto__, '值');
  });

  it('区分数组空洞与显式 undefined，保留尾部空洞和全空数组', () => {
    const sparse = new Array(9);
    sparse[2] = undefined;
    sparse[4] = sparse;
    const [copy, empty] = decode(encode([sparse, new Array(5)]));
    assert.equal(copy.length, 9);
    assert.deepEqual(Object.keys(copy), ['2', '4']);
    assert.equal(copy[2], undefined);
    assert.equal(copy[4], copy);
    assert.equal(empty.length, 5);
    assert.deepEqual(Object.keys(empty), []);
  });

  it('从非零偏移读取完整的数字、空值和 UTF-8 字符串', () => {
    const source = [
      0,
      -0,
      111,
      112,
      127,
      128,
      0xffffffff,
      2 ** 32,
      -7,
      1.125,
      Number.MIN_VALUE,
      Number.MAX_VALUE,
      NaN,
      Infinity,
      -Infinity,
      undefined,
      null,
      true,
      false,
      '',
      '\uFEFF头部\0' + '雷⚡🎯'.repeat(1024),
    ];
    const data = encode(source);
    const padded = new Uint8Array(data.length + 16);
    padded.set(data, 7);
    const copy = decode(padded.subarray(7, 7 + data.length));
    assert.deepEqual(copy, source);
  });

  it('字符串和对象共用消息内的引用编号，空洞只占一个字节', () => {
    // 根数组编号 0，字符串 a 编号 1，子数组编号 2。子数组的内容写在根数组之后。
    const bytes = Uint8Array.of(10, 4, 7, 1, 0, 0, 0, 97, 10, 129, 130, 2, 4, 128);
    const root = decode(bytes);
    assert.equal(root[0], 'a');
    assert.equal(root[2], 'a');
    assert.equal(root[1], root[3]);
    assert.equal(Object.hasOwn(root[1], 0), false);
    assert.equal(root[1][1], root);
    assert.deepEqual(encode(root), bytes);
  });

  it('深层图和超过单字节的引用编号均能往返', () => {
    const leaf = {};
    let root = leaf;
    for (let i = 0; i < 20000; i++) root = { next: root };
    leaf.self = leaf;
    leaf.root = root;
    const copy = decode(encode(root));
    let node = copy;
    for (let i = 0; i < 20000; i++) node = node.next;
    assert.equal(node.self, node);
    assert.equal(node.root, copy);
  });

  it('按出现顺序共用一组字段，保留字段不同的记录、字典和各自的值', () => {
    const data = [
      { id: 1, left: 0, right: 3 },
      { id: 2, left: 4, right: 1 },
      { id: 3, right: 3, left: 0 },
      Object.assign(Object.create(null), { id: 4, right: 0, left: 1 }),
      {},
      {},
    ];
    const copy = decode(encode(data));
    assert.deepEqual(copy, data);
    assert.deepEqual(Object.keys(copy[2]), ['id', 'right', 'left']);
    assert.notEqual(copy[4], copy[5]);
    // 一个字段 "x" 拥有引用编号 3。第二条记录只引用字段列表 0。
    assert.deepEqual(
      encode([{ x: 1 }, { x: 2 }]),
      Uint8Array.of(10, 2, 8, 8, 2, 7, 1, 0, 0, 0, 120, 17, 1, 18),
    );
    assert.throws(() => decode(Uint8Array.of(8, 4, 7, 1, 0, 0, 0, 120, 129, 17, 18)), /key/);
  });

  it('拒绝不支持的值及不完整的代理对', () => {
    for (const invalid of [
      () => 0,
      1n,
      Symbol(),
      new Date(),
      new Uint8Array(1),
      '\uD800',
      '\uDC00',
    ])
      assert.throws(() => encode({ nested: [invalid] }), TypeError);
  });

  it('拒绝截断的消息、多余的字节和损坏的字段', () => {
    const bytes = encode({ values: new Map([['内核', [-0.5, '尾']]]) });
    for (let end = 0; end < bytes.length; end++)
      assert.throws(() => decode(bytes.subarray(0, end)), RangeError);
    assert.throws(() => decode(Uint8Array.of(...bytes, 0)), /Trailing/);
    assert.throws(() => decode(Uint8Array.of(128)), /reference/);
    assert.throws(() => decode(Uint8Array.of(6, 128, 128, 128, 128, 16)), /length/);
    assert.throws(() => decode(Uint8Array.of(8, 1, 0, 0)), /key/);
    const withDefinitions = encode({ values: [1] }, Object.freeze({}));
    for (let end = 1; end < withDefinitions.length; end++)
      assert.throws(() => decode(withDefinitions.subarray(0, end)), RangeError);
    assert.throws(() => decode(Uint8Array.of(15)), /tag/);
    assert.throws(() => decode(Uint8Array.of(7, 1, 0, 0, 0, 255)), TypeError);
  });
});
