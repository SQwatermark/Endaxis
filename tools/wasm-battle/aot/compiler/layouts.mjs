import { snake, uniqueNames } from './symbols.mjs';

const arrayMethods = new Set([
  'keys',
  'values',
  'entries',
  'forEach',
  'push',
  'pop',
  'splice',
  'filter',
  'map',
  'slice',
  'includes',
  'find',
  'every',
  'some',
  'indexOf',
  'at',
  'sort',
  'reverse',
  'reduce',
  'findIndex',
  'flatMap',
  'flat',
  'shift',
  'join',
  'concat',
  'findLast',
]);
const tableMethods = new Set([
  'keys',
  'values',
  'entries',
  'forEach',
  'get',
  'has',
  'set',
  'add',
  'delete',
  'clear',
]);

/**
 * 类实例的非静态字段按声明顺序分槽，派生类复用父类前缀。
 * 对象字面量按属性顺序共享布局。保留顺序供剩余参数、展开和切面复制使用。
 */
export class Layouts {
  constructor(emitter, types) {
    this.emitter = emitter;
    this.types = types;
    this.specialized = { calls: 0, fields: 0, collections: 0 };
    this.classesByDeclaration = new Map();
    this.rows = [[]];
    this.records = new Map();
    this.extensions = [];
    this.columns = new Map();
    this.accessors = new Map();
    this.writers = new Map();
    this.calls = new Map();
    this.prototypes = new Map();
    this.nextName = uniqueNames([...emitter.info.functions.values()].map(f => f.rustName));
    this.slotName = uniqueNames();
    this.slots = [];
    for (const cls of emitter.info.classes.values()) this.describeClass(cls);
    for (const cls of emitter.info.classes.values()) {
      const declaration = types?.declaration(cls.name);
      if (declaration) this.classesByDeclaration.set(declaration, cls);
      for (const [key, member] of cls.instanceMethods) {
        const fn = emitter.info.functions.get(member);
        if (fn.captures.length || cls.offsets.has(key)) continue;
        let list = this.prototypes.get(key);
        if (!list) this.prototypes.set(key, (list = []));
        list.push({ id: cls.layout, fn: fn.rustName, kind: member.kind });
      }
    }
  }

  receiver(member) {
    if (!this.types || member.computed || member.property.type !== 'Identifier') return;
    const type = this.types.receiver(member.property);
    return typeof type === 'string' ? type : this.classesByDeclaration.get(type);
  }

  // 结构类型不保证运行时的类。只有接收者的实际布局与声明匹配时才走直达分支。
  member(source, member) {
    const key = this.emitter.key(member.property, member.computed);
    const receiver = this.receiver(member);
    const slot = receiver?.offsets?.get(key);
    let direct;
    if (slot !== undefined) {
      direct = `h.checked_field(object,${receiver.layout},${slot})`;
    } else if (
      (receiver === 'array' && member.property.name === 'length') ||
      ((receiver === 'map' || receiver === 'set') && member.property.name === 'size')
    ) {
      direct = `h.checked_size(object,${receiver === 'array'})`;
    }
    if (!direct) return this.property(source, key);
    this.specialized.fields++;
    return `{let object=${source};match ${direct}{Some(v)=>v,None=>${this.property('object', key)}}}`;
  }

  add(names) {
    const id = this.rows.length;
    this.rows.push(names);
    names.forEach((key, i) => {
      let positions = this.columns.get(key);
      if (!positions) this.columns.set(key, (positions = new Map()));
      let shapes = positions.get(i);
      if (!shapes) positions.set(i, (shapes = []));
      shapes.push(id);
    });
    return id;
  }

  describeClass(cls) {
    if (cls.layout) return;
    const { emitter } = this;
    let inherited = [];
    let parent;
    if (cls.node.superClass) {
      const binding = emitter.sym(cls.node.superClass);
      parent = [...emitter.info.classes.values()].find(c => emitter.sym(c.name) === binding);
      if (!parent) emitter.fail(cls.node, 'Unresolved base class');
      this.describeClass(parent);
      inherited = this.rows[parent.layout];
    }
    const names = new Set(inherited);
    const methods = new Map(parent?.instanceMethods);
    for (const member of cls.node.body.body) {
      if (member.static || member.kind === 'constructor') continue;
      if (member.computed) emitter.fail(member, 'Computed class field');
      const key = emitter.key(member.key, false);
      if (member.type.endsWith('Property')) names.add(key);
      else if (member.kind === 'method' || member.kind === 'get') methods.set(key, member);
    }
    // 构造器参数属性在打包后形如 this.definition = definition。
    // 仅把构造器开头连续、无条件的参数赋值并入布局，不改变枚举顺序。
    for (const statement of cls.ctor?.body.body ?? []) {
      const expr = statement.expression;
      if (expr?.callee?.type === 'Super') continue;
      const left = expr?.left;
      if (
        expr?.operator !== '=' ||
        left?.type !== 'MemberExpression' ||
        left.computed ||
        left.object.type !== 'ThisExpression' ||
        left.property.type !== 'Identifier' ||
        expr.right.type !== 'Identifier' ||
        !cls.ctor.params.some(p => (p.name ?? p.left?.name) === expr.right.name)
      )
        break;
      const key = emitter.key(left.property, false);
      if (methods.has(key)) break;
      names.add(key);
    }
    cls.layout = this.add([...names]);
    const base = cls.rustName.toUpperCase();
    cls.offsets = new Map(
      this.rows[cls.layout].map((key, i) => {
        const text = this.keyName(key);
        const name = this.slotName(base + '_' + text.toUpperCase());
        this.slots.push(`pub const ${name}:usize=${i};`);
        return [key, 'slots::' + name];
      }),
    );
    cls.instanceMethods = methods;
  }

  keyName(key) {
    const index = Number(key.slice(8, -1));
    return snake(this.emitter.literals[index].replace(/^\0\d+\./, '')) || 'field_' + index;
  }

  record(names) {
    const signature = names.join(',');
    let id = this.records.get(signature);
    if (id === undefined) {
      id = this.add(names);
      this.records.set(signature, id);
    }
    return id;
  }

  // 为 {...record, field} 预先分配结果布局。原来已有的键保留原位。
  extend(name, required, field) {
    const keys = required.map(key => this.emitter.literal(key));
    const extra = this.emitter.literal(field);
    this.extensions.push(() => {
      const arms = [];
      for (const source of [...this.records.values()]) {
        const row = this.rows[source];
        if (!keys.every(key => row.includes(key))) continue;
        const dest = row.includes(extra) ? source : this.record([...row, extra]);
        arms.push(`${source}=>Some(${dest}),`);
      }
      return `pub(crate) fn ${name}(layout:u16)->Option<u16>{
        match layout { ${arms.join('')}_=>None }
      }`;
    });
  }

  fixedSlot(member) {
    if (member.computed) return;
    const { emitter } = this;
    let cls;
    if (member.property.type === 'PrivateName') {
      cls = emitter.info.privateIds.get(member.property);
      emitter.native.engine?.checkPrivateAccess(cls, member.property);
    } else if (member.object.type === 'ThisExpression') {
      let f = emitter.fn;
      while (f.node.type === 'ArrowFunctionExpression') f = f.outer;
      if (!['ClassMethod', 'ClassPrivateMethod'].includes(f.node.type) || f.node.static) return;
      cls = f.parentClass;
    }
    return cls?.offsets.get(emitter.key(member.property, false));
  }

  // 只有按名字访问或动态添加的字段才进通用路径。已知字段的可能偏移
  // 在生成时确定。结构联合类型以布局编号选择分支，分支内仍是常量偏移。
  property(source, key) {
    if (!key.startsWith('V::text(')) return `h.get(${source},${key})?`;
    return `${this.reader(key)}(h,${source})?`;
  }

  reader(key) {
    if (!this.accessors.has(key))
      this.accessors.set(key, this.nextName('read_' + this.keyName(key)));
    return this.accessors.get(key);
  }

  writer(key) {
    if (!this.writers.has(key)) this.writers.set(key, this.nextName('write_' + this.keyName(key)));
    return this.writers.get(key);
  }

  store(source, key, value) {
    return `${this.writer(key)}(h,${source},${value})?;`;
  }

  positions(key) {
    const offsets = this.columns.get(key);
    if (!offsets) return;
    const arms = [...offsets].map(([i, shapes]) => `${shapes.join('|')}=>Some(${i}),`).join('');
    return `|id|match id{${arms}_=>None}`;
  }

  resolver(name, required = false) {
    const key = this.emitter.literal(name);
    if (!this.calls.has(key)) {
      const implementations = this.prototypes.get(key)?.filter(x => x.kind === 'method') ?? [];
      const arms = implementations.map(x => `${x.id}=>Method::Compiled(${x.fn}),`);
      if (arrayMethods.has(name)) arms.push(`ARRAY_RECEIVER=>Method::Collection("${name}"),`);
      if (tableMethods.has(name)) arms.push(`TABLE_RECEIVER=>Method::Collection("${name}"),`);
      if (!arms.length && !required) return;
      this.calls.set(key, { name: this.nextName('resolve_' + snake(name)), arms });
    }
    return this.calls.get(key).name;
  }

  // 在实参求值前选择目标方法，保留取方法时的副作用和可选链短路。
  invoke(member, receiver, args) {
    if (member.computed || member.property.type !== 'Identifier') return;
    const name = member.property.name;
    const resolver = this.resolver(name);
    if (!resolver) return;
    const key = this.emitter.literal(name);
    const method = `${resolver}(h,${receiver})?`;
    const type = this.receiver(member);
    const definition = this.prototypes
      .get(key)
      ?.find(m => m.kind === 'method' && m.id === type?.layout);
    let check, call;
    if (definition) {
      check = `h.known_instance(${receiver},${definition.id})`;
      call = `${definition.fn}(h,V::U,${receiver},params)?`;
      this.specialized.calls++;
    } else if (
      (type === 'map' || type === 'set') &&
      ['get', 'has', 'set', 'add', 'delete', 'clear'].includes(name)
    ) {
      check = `h.receiver_type(${receiver},${key})==TABLE_RECEIVER`;
      call =
        name === 'get'
          ? `h.map_value(${receiver},arg(params,0))`
          : `h.table_call(${receiver},"${name}",params)?`;
      this.specialized.collections++;
    } else if (
      type === 'array' &&
      ['push', 'pop', 'at', 'includes', 'indexOf', 'slice', 'splice', 'shift'].includes(name)
    ) {
      check = `h.receiver_type(${receiver},${key})==ARRAY_RECEIVER`;
      call = `h.array_call(${receiver},"${name}",params)?`;
      this.specialized.collections++;
    }
    if (!call) return `${method}.invoke(h,${receiver},${args})?`;
    return `{
      let other=if ${check}{None}else{Some(${method})};
      let params:&[V]=${args};
      match other{Some(m)=>m.invoke(h,${receiver},params)?,None=>${call}}
    }`;
  }

  emit() {
    if (this.emitter.native.engine && this.types?.records) {
      for (const keys of this.types.records()) {
        if (new Set(keys).size === keys.length)
          this.record(keys.map(key => this.emitter.literal(key)));
      }
    }
    const extensions = this.extensions.map(create => create());
    if (this.rows.length > 65534) throw Error('Too many record layouts');
    const accessors = [...this.accessors].map(([key, method]) => {
      let call = `h.column(o,${key},${this.positions(key) ?? '|_|None'})`;
      const getters = (this.prototypes.get(key) ?? [])
        .filter(m => m.kind === 'get')
        .map(x => `${x.id}=>${x.fn}(h,V::U,o,&[]),`);
      if (getters.length) call = `match h.receiver_type(o,${key}){${getters.join('')}_=>${call}}`;
      return `#[track_caller] pub(crate) fn ${method}(h:&Heap,o:V)->R{${call}}`;
    });
    const writers = [...this.writers].map(
      ([key, name]) =>
        `#[track_caller] pub(crate) fn ${name}(h:&Heap,o:V,v:V)->R{
        h.store_column(o,${key},v,${this.positions(key) ?? '|_|None'})
      }`,
    );
    const calls = [...this.calls].map(
      ([key, { name, arms }]) =>
        `#[track_caller] pub(crate) fn ${name}(h:&Heap,o:V)->Result<Method,V>{
        Ok(match h.receiver_type(o,${key}){${arms.join('')}_=>Method::Dynamic(h.column(o,${key},${this.positions(key) ?? '|_|None'})?)})
      }`,
    );
    const layouts = this.rows.map(row => `&[${row.join(',')}]`);
    const enumerable = this.rows.map(row =>
      row.every(key => !/^(?:\0|[0-9])/.test(this.emitter.literals[Number(key.slice(8, -1))])),
    );
    const signatures = new Map();
    for (const id of this.records.values()) {
      let hash = 0;
      for (const key of this.rows[id])
        hash = (Math.imul(hash, 31) + Number(key.slice(8, -1))) >>> 0;
      const ids = signatures.get(hash) ?? [];
      ids.push(id);
      signatures.set(hash, ids);
    }
    const shapes = [...signatures].map(([hash, ids]) => `${hash}=>&[${ids.join(',')}],`);
    return `mod slots{${this.slots.join('\n')}}
    pub static LAYOUTS:&[&[V]]=&[${layouts.join(',\n')}];
    pub static DIRECT_FIELDS:&[bool]=&[${enumerable.join(',')}];
    pub fn candidate_layouts(hash:u32)->&'static [u16]{match hash{
      ${shapes.join('\n')}_=>&[],
    }}
    ${extensions.join('\n')}
    ${accessors.join('\n')}
    ${writers.join('\n')}
    ${calls.join('\n')}`;
  }
}
