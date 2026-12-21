import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';
import { bundleKernel } from './compiler/source.mjs';
import { translate } from './compiler/translate.mjs';

const repo = path.resolve(import.meta.dirname, '../../..');
const tool = path.resolve(import.meta.dirname, '..');
const run = (cmd, args, cwd = repo) => execFileSync(cmd, args, { cwd, stdio: 'inherit' });

/** 正式内核和小型差分测试使用同一套翻译、源文件布局、Wasm 编译选项及依赖检查。 */
export function compileKernel(
  code,
  { root, types, translatedOnly = false, format = false, release = false },
) {
  const file = name => path.join(root, 'compiled', name);
  const { rust, files, ...stats } = translate(code, { types, translatedOnly });
  if (release && !translatedOnly && !stats.nativeBindings.Engine)
    throw Error('The full battle kernel requires a native session');
  mkdirSync(file(''), { recursive: true });
  writeFileSync(file('kernel.rs'), rust);
  const paths = [];
  for (const [name, body] of files) {
    const target = file('rust/' + name);
    mkdirSync(path.dirname(target), { recursive: true });
    writeFileSync(target, body);
    paths.push(target);
  }
  if (format) {
    for (let i = 0; i < paths.length; i += 40)
      run('rustfmt', [
        '--edition=2021',
        '--config',
        'skip_children=true',
        ...paths.slice(i, i + 40),
      ]);
  }
  const output = file('kernel.wasm');
  run(
    process.env.RUSTC ?? 'rustc',
    [
      '--edition=2021',
      '--target=wasm32-unknown-unknown',
      '--crate-type=cdylib',
      '--crate-name=endaxis_kernel',
      '-C',
      'panic=abort',
      '-C',
      'link-arg=-zstack-size=8388608',
      '-C',
      'target-feature=+bulk-memory,+nontrapping-fptoint',
      ...(release
        ? ['-C', 'opt-level=3', '-C', 'lto=fat', '-C', 'codegen-units=1']
        : ['-A', 'unused_imports']),
      ...(!release || translatedOnly ? ['-A', 'dead_code'] : []),
      'aot/native/lib.rs',
      '-o',
      output,
    ],
    root,
  );
  const bytes = readFileSync(output);
  const module = new WebAssembly.Module(bytes);
  const imports = WebAssembly.Module.imports(module);
  if (imports.length) throw Error('Unexpected native imports ' + JSON.stringify(imports));
  return { module, stats, byteLength: bytes.length };
}

export async function buildNative({ format = false, translatedOnly = false } = {}) {
  const { code, modules, types } = await bundleKernel();
  const { stats, byteLength } = compileKernel(code, {
    root: tool,
    types,
    release: true,
    format,
    translatedOnly,
  });
  const file = name => path.join(tool, 'compiled', name);
  writeFileSync(file('kernel.mjs'), code);
  writeFileSync(
    file('kernel-sources.json'),
    JSON.stringify({ modules, translatedOnly, ...stats }, null, 2),
  );
  console.log('Translated', modules.length, 'source files', stats);
  console.log('kernel.wasm', byteLength, 'bytes, no imports');
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const { values } = parseArgs({
    options: { format: { type: 'boolean' }, 'translated-only': { type: 'boolean' } },
  });
  run(process.execPath, ['tools/wasm-battle/aot/reference.mjs']);
  await buildNative({ format: values.format, translatedOnly: values['translated-only'] });
}
