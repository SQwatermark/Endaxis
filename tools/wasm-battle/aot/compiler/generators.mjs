import { parse } from '@babel/parser';
import { generate } from '@babel/generator';
import traverseModule from '@babel/traverse';

const traverse = traverseModule.default ?? traverseModule;
const text = node => generate(node, { comments: false }).code;

// 保留 yield 的暂停位置。迭代一项后，调用方可能释放对象或修改随后会遍历的集合。
// 转换只接受运行时用到的同步迭代方式。没有可用的转换时让整个构建失败。
function lowerIterator(method) {
  const names = new Set();
  const blocks = [];
  const push = value => blocks.push(value) - 1;
  const jump = next => `$pc = ${next}; continue;`;
  const assign = n =>
    n.declarations
      .map(d => {
        if (d.id.type !== 'Identifier') throw Error('Unsupported iterator binding');
        names.add(d.id.name);
        return d.init ? `${d.id.name} = ${text(d.init)};` : '';
      })
      .join('\n');
  function lower(n, next) {
    switch (n.type) {
      case 'BlockStatement':
        return n.body.reduceRight((after, child) => lower(child, after), next);
      case 'VariableDeclaration':
        return push(assign(n) + jump(next));
      case 'ExpressionStatement': {
        const e = n.expression;
        if (e.type !== 'YieldExpression') return push(text(n) + jump(next));
        if (!e.delegate) return push(`$pc=${next}; return ${text(e.argument)};`);
        return loop(text(e.argument), 'const $value', 'return $value;', next);
      }
      case 'IfStatement': {
        const yes = lower(n.consequent, next);
        const no = n.alternate ? lower(n.alternate, next) : next;
        return push(`$pc=${text(n.test)} ? ${yes} : ${no}; continue;`);
      }
      case 'ForStatement': {
        const check = push('');
        const update = push(text(n.update) + ';' + jump(check));
        const body = lower(n.body, update);
        blocks[check] = `$pc=${text(n.test)} ? ${body} : ${next}; continue;`;
        return push(assign(n.init) + jump(check));
      }
      case 'ForOfStatement': {
        // 每轮重新声明迭代变量，闭包捕获本轮的值。
        const test = n.body.type === 'IfStatement' && !n.body.alternate ? n.body.test : null;
        const exp = test ? n.body.consequent : n.body;
        if (
          exp.type !== 'ExpressionStatement' ||
          exp.expression.type !== 'YieldExpression' ||
          exp.expression.delegate
        )
          throw Error('Unsupported iterator body: ' + text(n));
        const result = `${test ? 'if (' + text(test) + ') ' : ''}return ${text(exp.expression.argument)};`;
        return loop(text(n.right), text(n.left).replace(/;$/, ''), result, next);
      }
      default:
        throw Error('Unsupported iterator statement: ' + n.type);
    }
  }
  function loop(source, binding, body, next) {
    const step = push(`const $item = $iterNext($iterator);
       if ($iterDone($item)) { ${jump(next)} }
       ${binding} = $item;
       ${body} continue;`);
    return push(`$iterator=$iter(${source});${jump(step)}`);
  }
  const start = lower(method.body, push('return $end();'));
  const source = `function init(){
    let $pc=${start}, $iterator${[...names].map(x => ', ' + x).join('')};
    return $generator(()=>{
      while(true) {
        switch($pc) {
          ${blocks.map((b, i) => `case ${i}: { ${b} }`).join('\n')}
        }
      }
    });
  }`;
  // 包装为普通函数时原类的私有字段声明暂不可见。其余解析错误都应在构建时报告。
  const parsed = parse(source, { allowSuperOutsideMethod: true, errorRecovery: true });
  for (const error of parsed.errors)
    if (error.reasonCode !== 'InvalidPrivateFieldResolution') throw error;
  method.body = parsed.program.body[0].body;
  method.generator = false;
}

export function parseModule(code) {
  const ast = parse(code, { sourceType: 'module', attachComment: false });
  traverse(ast, {
    noScope: true,
    Function(p) {
      if (p.node.generator) {
        lowerIterator(p.node);
        p.skip();
      }
    },
  });
  return ast;
}
