import { snake, uniqueNames } from './symbols.mjs';

const staticOps = new Set([
  'Object.keys',
  'Object.values',
  'Object.entries',
  'Object.hasOwn',
  'Object.is',
  'Object.freeze',
  'Object.fromEntries',
  'Object.assign',
  'Object.create',
  'Object.defineProperty',
  'Array.isArray',
  'Array.from',
  'Number.isSafeInteger',
  'Number.isInteger',
  'Number.isNaN',
  'Number.isFinite',
  'Math.max',
  'Math.min',
  'Math.trunc',
  'Math.ceil',
  'Math.sqrt',
  'Math.floor',
  'Math.abs',
  'Math.fround',
  'Math.imul',
  'Math.pow',
  'JSON.parse',
  'JSON.stringify',
]);
const globals = new Set([
  'Object',
  'Number',
  'Array',
  'Set',
  'Map',
  'WeakSet',
  'WeakMap',
  'Symbol',
  'String',
  'Boolean',
  'Error',
  'TypeError',
  'RangeError',
  'AggregateError',
  'structuredClone',
  'encodeURIComponent',
]);
const constants = new Map([
  ['Infinity', 'f64::INFINITY'],
  ['Number.MAX_VALUE', 'f64::MAX'],
  ['Number.EPSILON', 'f64::EPSILON'],
  ['Number.POSITIVE_INFINITY', 'f64::INFINITY'],
  ['Number.NEGATIVE_INFINITY', 'f64::NEG_INFINITY'],
  ['Number.MAX_SAFE_INTEGER', '9007199254740991.0'],
]);
const nativeMath = { floor: 'floor', ceil: 'ceil', sqrt: 'sqrt', abs: 'abs', trunc: 'trunc' };
const arrayVisitors = new Set([
  'map',
  'filter',
  'some',
  'every',
  'forEach',
  'reduce',
  'flatMap',
  'find',
  'findIndex',
  'findLast',
]);
// 仅这几种已知匹配需要原生实现。构建时连同标志位一起核对，不能等到战斗命中该分支才发现遗漏。
const patterns = new Map([
  [/^entries\[(\d+)\]/.toString(), 'EntryPrefix'],
  [/^ability-entity:([1-9]\d*)$/.toString(), 'AbilityEntity'],
  [/[\p{L}_]/u.toString(), 'Letter'],
  [/^(?:unknown|unresolved)(?:[:/]|$)/i.toString(), 'Placeholder'],
]);
// 只转换真实控制字符，保留正则中的 \b 和字符串中的字面反斜杠。
export const quoted = s =>
  '"' +
  s.replace(/[\u0000-\u001f"\\]/gu, c =>
    c === '"' || c === '\\' ? '\\' + c : '\\u{' + c.codePointAt(0).toString(16) + '}',
  ) +
  '"';
export function local(sym) {
  return sym.rustName;
}

export class Expressions {
  labels = new Map();
  labelName = uniqueNames();

  // 给业务枚举值和分支标签保留可读名称。编号只用于当前构建的字符串池。
  textValue(text) {
    if (!this.labels.has(text)) {
      const stem = snake(text).slice(0, 60).toUpperCase();
      const name = this.labelName(/^[A-Z]/.test(stem) ? stem : 'S_' + (stem || 'TEXT'));
      this.labels.set(text, { name, value: this.literal(text) });
    }
    return 'labels::' + this.labels.get(text).name;
  }

  literal(text) {
    if (!this.strings.has(text)) {
      this.strings.set(text, this.strings.size);
      this.literals.push(text);
    }
    return `V::text(${this.strings.get(text)})`;
  }
  sym(n) {
    const sym = this.info.names.get(n);
    if (!sym) this.fail(n, 'Unknown binding ' + n.name);
    return sym;
  }
  read(sym) {
    if (sym.global) return `h.global(globals::${sym.rustName.toUpperCase()})`;
    return sym.boxed ? `h.unbox(${local(sym)})` : local(sym);
  }
  field(source, key) {
    return this.layouts.property(source, key);
  }
  member(source, n) {
    const slot = this.layouts.fixedSlot(n);
    if (slot !== undefined) return `h.fixed(${source},${slot})`;
    return this.layouts.member(source, n);
  }
  key(n, computed) {
    if (computed && n.type !== 'StringLiteral') return this.expr(n);
    if (n.type === 'PrivateName')
      return this.literal(`\0${this.info.privateIds.get(n).id}.${n.id.name}`);
    return this.literal(String(n.name ?? n.value));
  }
  closure(n) {
    const f = this.info.functions.get(n);
    if (f.local) return this.stackFunction(f, f.rustName);
    const receiver = n.type === 'ArrowFunctionExpression' ? (f.receiver ? 's' : 'V::U') : 'V::HOLE';
    return `h.function(${f.rustName},&[${f.captures.map(local).join(',')}],${receiver})`;
  }
  stackFunction(f, name) {
    const receiver = f.node.type === 'ArrowFunctionExpression' && f.receiver ? 's' : 'V::U';
    return `move |items:&[V]| ${name}(h,&[${f.captures.map(local).join(',')}],${receiver},items)`;
  }
  // 内建的数组遍历不会保存回调。只在接收者确实是数组且没有同名自有字段时
  // 使用栈上的捕获。其他对象的方法可以保留传入函数，仍需提供独立身份。
  arrayVisitor(member, params, fallback) {
    const name = member.property.name;
    if (
      member.computed ||
      !arrayVisitors.has(name) ||
      params.length !== 1 ||
      params[0].type !== 'ArrowFunctionExpression'
    )
      return fallback;
    const f = this.info.functions.get(params[0]);
    f.visitor ??= this.layouts.nextName(f.rustName + '_visit');
    return `if h.receiver_type(r,${this.literal(name)})==ARRAY_RECEIVER{
      let visit=${this.stackFunction(f, f.visitor)};
      h.visit_array(r,"${name}",None,|_,items|visit(items))?
    }else{${fallback}}`;
  }
  list(nodes) {
    if (!nodes.some(n => n?.type === 'SpreadElement'))
      return `vec![${nodes.map(n => (n ? this.expr(n) : 'V::HOLE')).join(',')}]`;
    return `{let mut xs=Vec::new();${nodes
      .map(n =>
        n?.type === 'SpreadElement'
          ? `xs.extend(h.items(${this.expr(n.argument)})?);`
          : `xs.push(${n ? this.expr(n) : 'V::HOLE'});`,
      )
      .join('\n')} xs}`;
  }
  args(nodes) {
    if (nodes.some(n => n.type === 'SpreadElement')) return '&' + this.list(nodes);
    return `&[${nodes.map(n => this.expr(n)).join(',')}]`;
  }
  // 无参工厂只返回一组普通字段时，把展开后的字段直接放入外层记录。
  // 保留各字段的求值顺序，遇到覆盖、计算键、访问器或其他语句就走标准展开。
  recordProperties(n) {
    if (!n.properties.some(p => p.type === 'SpreadElement')) return n.properties;
    const props = [];
    for (const p of n.properties) {
      if (p.type !== 'SpreadElement') {
        props.push(p);
        continue;
      }
      const call = p.argument;
      if (
        call.type !== 'CallExpression' ||
        call.arguments.length ||
        call.callee.type !== 'Identifier'
      )
        return;
      const binding = this.info.names.get(call.callee);
      if (
        !binding?.global ||
        binding.mutable ||
        !binding.fn ||
        this.native.bound.has(binding.fn.name)
      )
        return;
      const fn = binding.fn.node;
      if (fn.params.length || fn.body.body.length !== 1) return;
      const ret = fn.body.body[0];
      if (ret.type !== 'ReturnStatement' || ret.argument?.type !== 'ObjectExpression') return;
      for (const field of ret.argument.properties) {
        if (field.type !== 'ObjectProperty' || field.computed) return;
        const value = field.value;
        if (
          !['NumericLiteral', 'StringLiteral', 'BooleanLiteral', 'NullLiteral'].includes(
            value.type,
          ) &&
          !(
            value.type === 'MemberExpression' &&
            !value.computed &&
            value.object.type === 'Identifier' &&
            this.info.names.get(value.object)?.global
          )
        )
          return;
        props.push(field);
      }
    }
    return props;
  }
  // 可选字段在固定槽中留空。分支只执行一次，不为不同字段组合枚举布局。
  conditionalRecord(n) {
    const keys = [];
    const steps = [];
    const fields = node =>
      node.type === 'ObjectExpression' &&
      node.properties.every(p => p.type === 'ObjectProperty' && !p.computed);
    const group = (properties, test, when) => {
      const start = keys.length;
      for (const p of properties) keys.push(this.key(p.key, false));
      steps.push({ properties, test, when, start });
    };
    for (const item of n.properties) {
      if (item.type === 'ObjectProperty' && !item.computed) {
        group([item]);
        continue;
      }
      if (item.type !== 'SpreadElement') return;
      const branch = item.argument;
      if (
        branch.type === 'ConditionalExpression' &&
        fields(branch.consequent) &&
        fields(branch.alternate)
      ) {
        group(branch.consequent.properties, branch.test, true);
        group(branch.alternate.properties, null, false);
      } else if (fields(branch)) group(branch.properties);
      else return;
    }
    if (!keys.length || new Set(keys).size !== keys.length || !steps.some(s => s.test)) return;
    const assignments = steps.map(({ properties, start, test, when }) => {
      const body = () =>
        properties.map((p, i) => `slots[${start + i}]=${this.expr(p.value)};`).join('\n');
      if (test) return `if h.truth(${this.expr(test)}){${body()}}`;
      return when === false ? `else{${body()}}` : body();
    });
    return `{let mut slots=[V::HOLE;${keys.length}];${assignments.join('\n')} h.record(${this.layouts.record(keys)},&slots)}`;
  }
  object(n) {
    const props = this.recordProperties(n);
    if (
      props?.every(
        p =>
          !p.computed &&
          (p.type === 'ObjectProperty' || (p.type === 'ObjectMethod' && p.kind === 'method')),
      )
    ) {
      if (!props.length) return 'h.object(&[])';
      const names = props.map(p => this.key(p.key, false));
      if (new Set(names).size === names.length) {
        const values = props.map(p =>
          p.type === 'ObjectMethod' ? this.closure(p) : this.expr(p.value),
        );
        return (
          this.native.record(n, names, values) ??
          `h.record(${this.layouts.record(names)},&[${values.join(',')}])`
        );
      }
    }
    const conditional = this.conditionalRecord(n);
    if (conditional) return conditional;
    // 展开字面量的中间结果不能逃逸。先在本地保持字段顺序，最后一次写入对象池。
    if (
      n.properties.every(
        p => p.type === 'SpreadElement' || (p.type === 'ObjectProperty' && !p.computed),
      )
    ) {
      const statements = n.properties.map(p => {
        if (p.type === 'SpreadElement')
          return `h.extend_fields(&mut fields,${this.expr(p.argument)})?;`;
        return `fields.insert(${this.key(p.key, false)},${this.expr(p.value)});`;
      });
      return `{let mut fields=heap::Fields::with_capacity(${n.properties.length});\n${statements.join('\n')}\nh.alloc(Data::from_fields(fields))}`;
    }
    const entries = n.properties.map(p => {
      if (p.type === 'SpreadElement') return `h.spread(o,${this.expr(p.argument)})?;`;
      const key = this.key(p.key, p.computed);
      if (p.type === 'ObjectProperty') return `h.define(o,${key},${this.expr(p.value)});`;
      if (p.type === 'ObjectMethod') return `h.method(o,${key},${this.closure(p)}, "${p.kind}");`;
      this.fail(p);
    });
    return `{let o=h.object(&[]);\n${entries.join('\n')}\no}`;
  }
  // 可选链短路整个后缀。括号及子表达式从新的短路位置开始。
  chain(n, exit) {
    const call = n.type.includes('Call');
    const member = call ? n.callee : n;
    const hasReceiver =
      call && ['MemberExpression', 'OptionalMemberExpression'].includes(member.type);
    const base = hasReceiver || !call ? member.object : member;
    const source =
      base.type.startsWith('Optional') && !base.extra?.parenthesized
        ? this.chain(base, exit)
        : this.expr(base);
    const parts = [`let r=${source};`];
    if ((!call || hasReceiver) && member.optional)
      parts.push(`if r.is_nullish(){break ${exit} V::U}`);
    const args = call ? this.args(n.arguments) : null;
    if (hasReceiver && !n.optional) {
      const invoke = this.layouts.invoke(member, 'r', args);
      if (invoke) return `{${parts.join('\n')} ${this.arrayVisitor(member, n.arguments, invoke)}}`;
    }
    if (!call || hasReceiver) parts.push(`let m=${this.member('r', member)};`);
    else parts.push('let m=r;');
    if (call && n.optional) parts.push(`if m.is_nullish(){break ${exit} V::U}`);
    parts.push(call ? `h.call(m,${hasReceiver ? 'r' : 'V::U'},${args})?` : 'm');
    return `{${parts.join('\n')}}`;
  }
  builtin(name, n) {
    const a = n.arguments,
      first = () => this.expr(a[0]);
    if (name === '$iter') return `h.iter(${first()})?`;
    if (name === '$iterNext') return `h.iter_next(${first()})?.unwrap_or(V::HOLE)`;
    if (name === '$iterDone') return `V::bool(${first()}==V::HOLE)`;
    if (name === '$end') return 'V::HOLE';
    if (name === '$generator') return `h.alloc(Data::Generator(${first()}))`;
    if (!(globals.has(name) || staticOps.has(name))) this.fail(n, 'Unsupported builtin ' + name);
    if (a.length === 1 && a[0].type !== 'SpreadElement') {
      if (name === 'Math.fround') return `V::num(h.num(${first()}) as f32 as f64)`;
      if (name.startsWith('Math.') && nativeMath[name.slice(5)])
        return `V::num(h.num(${first()}).${nativeMath[name.slice(5)]}())`;
      if (name === 'Boolean') return `V::bool(h.truth(${first()}))`;
      if (name === 'Number') return `V::num(h.num(${first()}))`;
      if (name === 'Number.isFinite') return `V::bool(${first()}.number().is_finite())`;
      if (name === 'Object.freeze') return `h.freeze(${first()})`;
      if (name === 'structuredClone') return `h.clone_graph(${first()})?`;
    }
    return `h.builtin("${name}",V::U,${this.args(a)})?`;
  }
  staticName(n) {
    if (n.type === 'Identifier' && !this.info.names.has(n)) return n.name;
    if (
      n.type === 'MemberExpression' &&
      !n.computed &&
      n.object.type === 'Identifier' &&
      !this.info.names.has(n.object)
    )
      return n.object.name + '.' + n.property.name;
  }
  invoke(n) {
    const c = n.callee;
    const name = this.staticName(c);
    if (name) return this.builtin(name, n);
    const args = this.args(n.arguments);
    if (n.type === 'NewExpression') return `h.construct(${this.expr(c)},${args})?`;
    if (c.type === 'Super')
      return `h.call(${this.expr(this.fn.parentClass.node.superClass)},s,${args})?`;
    if (c.type === 'Identifier') {
      const sym = this.sym(c);
      if (sym.direct) return `${local(sym)}(${args})?`;
      if (sym.global && sym.fn) return `${sym.fn.rustName}(h,V::U,V::U,${args})?`;
    }
    if (c.type === 'MemberExpression') {
      if (c.object.type === 'Super')
        return `h.call(h.get(h.prototype(${this.expr(this.fn.parentClass.node.superClass)}),${this.key(c.property, c.computed)})?,s,${args})?`;
      if (c.property.type === 'PrivateName') {
        const cls = this.info.privateIds.get(c.property);
        const method = cls.methods.get(c.property.id.name);
        if (method && !this.info.functions.get(method).captures.length)
          return `${this.info.functions.get(method).rustName}(h,V::U,${this.expr(c.object)},${args})?`;
      }
      const invoke = this.layouts.invoke(c, 'r', args);
      if (invoke)
        return `{let r=${this.expr(c.object)};${this.arrayVisitor(c, n.arguments, invoke)}}`;
      return `{let r=${this.expr(c.object)}; let m=${this.member('r', c)};h.call(m,r,${args})?}`;
    }
    return `h.call(${this.expr(c)},V::U,${args})?`;
  }
  // 条件上下文直接生成 bool。只有需要保留 &&、|| 的操作数本身时才生成值。
  condition(n) {
    if (n.type === 'BooleanLiteral') return String(n.value);
    if (n.type === 'UnaryExpression' && n.operator === '!')
      return `!(${this.condition(n.argument)})`;
    if (n.type === 'LogicalExpression' && n.operator !== '??')
      return `(${this.condition(n.left)})${n.operator}(${this.condition(n.right)})`;
    if (n.type === 'BinaryExpression') {
      const op = n.operator;
      if (op === '===' || op === '!==') {
        if (n.left.operator === 'typeof' && n.right.type === 'StringLiteral') {
          const method = { number: 'is_num', string: 'is_str' }[n.right.value];
          if (method) return `${op === '!==' ? '!' : ''}${this.expr(n.left.argument)}.${method}()`;
        }
        const a = this.expr(n.left),
          b = this.expr(n.right);
        // 数值需要单独处理 NaN 和 ±0。其余字面量的表示是唯一的。
        if (
          ['StringLiteral', 'BooleanLiteral', 'NullLiteral'].includes(n.right.type) ||
          b === 'V::U'
        )
          return `(${a}) ${op.slice(0, 2)} ${b}`;
        return `${op === '!==' ? '!' : ''}h.eq(${a},${b})`;
      }
      if (['>', '<', '>=', '<='].includes(op)) {
        const a = this.expr(n.left),
          b = this.expr(n.right);
        if (n.left.type === 'NumericLiteral' || n.right.type === 'NumericLiteral')
          return `h.num(${a}) ${op} h.num(${b})`;
        return `h.compare(${a},${b},"${op}")`;
      }
    }
    return `h.truth(${this.expr(n)})`;
  }
  binary(op, a, b) {
    switch (op) {
      case '==':
      case '!=':
        return `V::bool(${op === '!=' ? '!' : ''}h.loose(${a},${b}))`;
      case '+':
        return `h.add(${a},${b})`;
      case '-':
      case '*':
      case '/':
      case '%':
        return `V::num(h.num(${a}) ${op} h.num(${b}))`;
      case '&':
      case '|':
      case '^':
        return `V::num((h.int(${a}) ${op} h.int(${b})) as f64)`;
      case '>>>':
        return `V::num((h.int(${a}) as u32).wrapping_shr(h.int(${b}) as u32) as f64)`;
      case 'in':
        return `V::bool(h.contains(${a},${b}))`;
      case 'instanceof':
        return `V::bool(h.instance_of(${a},${b}))`;
      default:
        throw Error('Unsupported binary ' + op);
    }
  }
  mutation(n) {
    const l = n.left ?? n.argument;
    const op = n.operator;
    let pre = '',
      read,
      write;
    if (l.type === 'Identifier') {
      const sym = this.sym(l);
      read = this.read(sym);
      write = value => this.assignName(sym, value);
    } else if (l.type === 'MemberExpression') {
      const slot = this.layouts.fixedSlot(l);
      pre = `let receiver=${this.expr(l.object)};`;
      if (slot !== undefined && op !== 'delete') {
        read = `h.fixed(receiver,${slot})`;
        write = value => `h.write_fixed(receiver,${slot},${value});`;
      } else if (op !== 'delete' && (!l.computed || l.property.type === 'StringLiteral')) {
        const key = this.key(l.property, l.computed);
        if (op !== '=') read = this.field('receiver', key);
        write = value => this.layouts.store('receiver', key, value);
      } else {
        pre += `let key=${this.key(l.property, l.computed)};`;
        read = 'h.get(receiver,key)?';
        write = value => `h.set(receiver,key,${value})?;`;
      }
      if (op === 'delete') return `{${pre} V::bool(h.delete(receiver,key))}`;
    } else this.fail(l, 'Invalid mutation');
    const update = n.type === 'UpdateExpression';
    if (op !== '=') pre += `let old=${read};`;
    const guarded = op === '??=' || op === '||=';
    const value = update
      ? `V::num(h.num(old) ${op[0]} 1.0)`
      : op === '=' || guarded
        ? this.expr(n.right)
        : this.binary(op.slice(0, -1), 'old', this.expr(n.right));
    const set = `let new_value=${value};${write('new_value')} ${update && !n.prefix ? 'old' : 'new_value'}`;
    return `{${pre} ${guarded ? `if ${op === '??=' ? 'old.is_nullish()' : '!h.truth(old)'}{${set}}else{old}` : set}}`;
  }
  expr(n) {
    const bound = this.nativeExpressions?.get(n);
    if (bound) return bound();
    switch (n.type) {
      case 'Identifier': {
        const sym = this.info.names.get(n);
        if (sym) return this.read(sym);
        if (n.name === 'Infinity') return 'V::num(f64::INFINITY)';
        if (globals.has(n.name)) return `h.native("${n.name}")`;
        this.fail(n, 'Unknown identifier ' + n.name);
        break;
      }
      case 'ThisExpression':
        return 's';
      case 'BooleanLiteral':
        return n.value ? 'V::T' : 'V::F';
      case 'NumericLiteral':
        return `V::num(${n.value}f64)`;
      case 'StringLiteral':
        return this.textValue(n.value);
      case 'NullLiteral':
        return 'V::NULL';
      case 'TemplateLiteral': {
        const values = n.quasis
          .flatMap((q, i) => [
            q.value.cooked ? this.literal(q.value.cooked) : null,
            n.expressions[i] ? this.expr(n.expressions[i]) : null,
          ])
          .filter(Boolean);
        return `h.concat(&[${values.join(',')}])`;
      }
      case 'RegExpLiteral': {
        const pattern = patterns.get(`/${n.pattern}/${n.flags}`);
        if (!pattern) this.fail(n, 'Unsupported regular expression');
        return `h.alloc(Data::Regex(strings::Pattern::${pattern}))`;
      }
      case 'MemberExpression': {
        const name = this.staticName(n);
        if (constants.has(name)) return `V::num(${constants.get(name)})`;
        if (staticOps.has(name)) return `h.native("${name}")`;
        if (name) this.fail(n, 'Unsupported static property ' + name);
        return this.member(this.expr(n.object), n);
      }
      case 'OptionalMemberExpression':
      case 'OptionalCallExpression': {
        const end = this.label();
        return `${end}:${this.chain(n, end)}`;
      }
      case 'CallExpression':
      case 'NewExpression':
        return this.invoke(n);
      case 'UnaryExpression': {
        if (n.operator === 'delete') return this.mutation(n);
        const value = this.expr(n.argument);
        switch (n.operator) {
          case 'void':
            return n.argument.type === 'NumericLiteral' ? 'V::U' : `{let _=${value};V::U}`;
          case '!':
            return `V::bool(!h.truth(${value}))`;
          case 'typeof':
            return `h.type_of(${value})`;
          case '+':
          case '-':
            return `V::num(${n.operator === '-' ? '-' : ''}h.num(${value}))`;
          default:
            this.fail(n);
        }
        break;
      }
      case 'ObjectExpression':
        return this.object(n);
      case 'ArrayExpression':
        return `h.array(${this.list(n.elements)})`;
      case 'ArrowFunctionExpression':
      case 'FunctionExpression':
        return this.closure(n);
      case 'UpdateExpression':
      case 'AssignmentExpression':
        return this.mutation(n);
      case 'BinaryExpression': {
        if (['===', '!==', '>', '<', '>=', '<='].includes(n.operator))
          return `V::bool(${this.condition(n)})`;
        return this.binary(n.operator, this.expr(n.left), this.expr(n.right));
      }
      case 'LogicalExpression': {
        const test = { '||': '!h.truth(v)', '&&': 'h.truth(v)', '??': 'v.is_nullish()' }[
          n.operator
        ];
        return `{let v=${this.expr(n.left)};if ${test}{${this.expr(n.right)}}else{v}}`;
      }
      case 'ConditionalExpression':
        return `if ${this.condition(n.test)}{${this.expr(n.consequent)}}else{${this.expr(n.alternate)}}`;
      default:
        this.fail(n);
    }
  }
}
