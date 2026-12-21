import { SourceMap } from 'node:module';
import path from 'node:path';
import ts from 'typescript';

// 只展开能由源码确定的字段组合。限制单个对象的候选数，避免多个可选分支相乘。
function recordKeys(node, budget = 8) {
  if (ts.isParenthesizedExpression(node)) return recordKeys(node.expression, budget);
  if (ts.isConditionalExpression(node)) {
    if (budget < 2) return;
    const left = recordKeys(node.whenTrue, budget - 1);
    if (!left) return;
    const right = recordKeys(node.whenFalse, budget - left.length);
    if (right) return [...left, ...right];
    return;
  }
  if (!ts.isObjectLiteralExpression(node)) return;
  let rows = [[]];
  for (const property of node.properties) {
    if (ts.isSpreadAssignment(property)) {
      const extra = recordKeys(property.expression, Math.floor(budget / rows.length));
      if (!extra) return;
      rows = rows.flatMap(keys => extra.map(fields => keys.concat(fields)));
    } else if (
      (ts.isPropertyAssignment(property) || ts.isShorthandPropertyAssignment(property)) &&
      (ts.isIdentifier(property.name) || ts.isStringLiteral(property.name))
    ) {
      for (const keys of rows) keys.push(property.name.text);
    } else return;
  }
  return rows;
}

/**
 * 通过源码映射找回打包前属性接收者的 TS 类型。只用声明身份作提示。
 * 同名类、结构类型、子类和运行时覆盖都不能单凭类型注解免去身份核对。
 */
export function sourceTypes(root, entry, sourceMap) {
  const map = new SourceMap(sourceMap);
  const program = ts.createProgram([path.resolve(root, entry)], {
    noEmit: true,
    strict: true,
    skipLibCheck: true,
    target: ts.ScriptTarget.ESNext,
    module: ts.ModuleKind.ESNext,
    moduleResolution: ts.ModuleResolutionKind.Bundler,
    allowImportingTsExtensions: true,
    types: [],
  });
  const checker = program.getTypeChecker();
  const files = new Map();
  function indexFile(source) {
    const file = program.getSourceFile(path.resolve(root, source));
    const byPosition = new Map();
    if (file) {
      function visit(node) {
        if ((ts.isClassDeclaration(node) || ts.isPropertyAccessExpression(node)) && node.name) {
          byPosition.set(node.name.getStart(file), node);
        }
        ts.forEachChild(node, visit);
      }
      visit(file);
    }
    return { file, byPosition };
  }
  function original(token) {
    if (!token?.loc) return;
    const { line, column } = token.loc.start;
    const at = map.findEntry(line - 1, column);
    if (!at.originalSource || at.generatedLine !== line - 1 || at.generatedColumn !== column)
      return;
    if (!files.has(at.originalSource)) files.set(at.originalSource, indexFile(at.originalSource));
    const { file, byPosition } = files.get(at.originalSource);
    if (!file) return;
    return byPosition.get(file.getPositionOfLineAndCharacter(at.originalLine, at.originalColumn));
  }
  return {
    // 从程序与契约的声明收集常用字段顺序。传输时仍核对整组名字，
    // 可选字段和动态字典即使没有匹配也能以原来的顺序往返。
    *records() {
      for (const file of program.getSourceFiles()) {
        if (file.isDeclarationFile) continue;
        const rel = path.relative(root, file.fileName).replaceAll('\\', '/');
        if (
          !rel.startsWith('packages/game-data-contract/src/') &&
          !rel.startsWith('src/core/combat/') &&
          !rel.startsWith('src/core/compiler/') &&
          !rel.startsWith('src/core/game-data/') &&
          !rel.startsWith('src/application/simulation/')
        )
          continue;
        const records = [];
        function collect(node) {
          if (ts.isObjectLiteralExpression(node) && node.properties.length) {
            for (const keys of recordKeys(node) ?? []) {
              if (keys.length) records.push(keys);
            }
          }
          if (ts.isTypeLiteralNode(node) || ts.isInterfaceDeclaration(node)) {
            const data = node.members.filter(
              m =>
                ts.isPropertySignature(m) &&
                (ts.isIdentifier(m.name) || ts.isStringLiteral(m.name)),
            );
            if (data.length) {
              records.push(data.map(m => m.name.text));
              if (data.some(m => m.questionToken)) {
                const required = data.filter(m => !m.questionToken);
                if (required.length) records.push(required.map(m => m.name.text));
              }
            }
          }
          ts.forEachChild(node, collect);
        }
        collect(file);
        yield* records;
      }
    },
    declaration(name) {
      const node = original(name);
      if (node && ts.isClassDeclaration(node)) return node;
    },
    receiver(property) {
      const originalNode = original(property);
      if (
        !originalNode ||
        !ts.isPropertyAccessExpression(originalNode) ||
        originalNode.name.text !== property.name
      )
        return;
      const type = checker.getNonNullableType(checker.getTypeAtLocation(originalNode.expression));
      if (checker.isArrayType(type) || checker.isTupleType(type)) return 'array';
      const symbol = type.getSymbol();
      const decl = symbol?.valueDeclaration;
      if (decl && ts.isClassDeclaration(decl)) return decl;
      if (symbol?.declarations?.some(d => program.isSourceFileDefaultLibrary(d.getSourceFile()))) {
        if (['Map', 'ReadonlyMap', 'WeakMap'].includes(symbol.name)) return 'map';
        if (['Set', 'ReadonlySet', 'WeakSet'].includes(symbol.name)) return 'set';
      }
    },
  };
}
