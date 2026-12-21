import { build } from 'esbuild';
import path from 'node:path';
import { sourceTypes } from './types.mjs';

const root = path.resolve(import.meta.dirname, '../../../..');
const sessions = new Set([
  'tools/wasm-battle/aot/entry.ts',
  'src/application/simulation/combatInputSchedule.ts',
  'src/application/simulation/standardPlayerDamageCombatSession.ts',
]);

export function assertKernelModules(modules) {
  const unexpected = modules.filter(
    name =>
      !sessions.has(name) &&
      !name.startsWith('packages/game-data-contract/src/') &&
      !(
        name.startsWith('src/core/') &&
        !name.startsWith('src/core/projection/') &&
        !name.startsWith('src/core/project/')
      ),
  );
  if (unexpected.length)
    throw Error('Host dependency in the battle kernel: ' + unexpected.join(', '));
}

/** 从正式会话入口收集所有静态依赖，拒绝额外的模块加载。 */
export async function bundleKernel() {
  const result = await bundleSource('tools/wasm-battle/aot/entry.ts');
  assertKernelModules(result.modules);
  return result;
}

export async function bundleSource(entry) {
  const { outputFiles, metafile } = await build({
    absWorkingDir: root,
    entryPoints: [entry],
    outfile: 'kernel.mjs',
    sourcemap: 'external',
    sourcesContent: false,
    bundle: true,
    format: 'esm',
    platform: 'browser',
    target: 'esnext',
    charset: 'utf8',
    minify: false,
    write: false,
    metafile: true,
  });
  const output = metafile.outputs['kernel.mjs'];
  if (outputFiles.length !== 2 || !output || output.imports.length)
    throw Error('The battle kernel must be a single module with no external imports');
  const modules = Object.keys(output.inputs).filter(name => output.inputs[name].bytesInOutput > 0);
  const code = outputFiles.find(f => f.path.endsWith('.mjs')).text;
  const sourceMap = JSON.parse(outputFiles.find(f => f.path.endsWith('.map')).text);
  return { code, modules, types: sourceTypes(root, entry, sourceMap) };
}
