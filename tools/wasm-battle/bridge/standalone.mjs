import { build } from 'vite';
import fs from 'node:fs';
import path from 'node:path';

const root = path.resolve(import.meta.dirname, '..');
const entry = path.join(root, 'bridge', 'worker.mjs');
const projection = String.raw`
export {toSimulationWorkerResult} from '/src/application/simulation/scenarioSimulationWorkerProtocol'
export {collectScenarioResult} from '/src/application/simulation/scenarioSimulationRuntime'
export {projectSkillDiagnostics} from '/src/core/projection/skillDiagnostics'
export {CombatReceiptCollector} from '/src/core/combat/receipt/combatReceipt'
export {createBuffReceipts} from '/src/core/combat/receipt/buffReceipts'
export {deriveHitId} from '/src/core/combat/timeline/deriveHitId'
export {CombatResources} from '/src/core/combat/resources/combatResources'
export {attributeModifierValues} from '/src/core/combat/attributes/combatAttributes'
`;
const { output } = await build({
  configFile: false,
  root: process.cwd(),
  logLevel: 'error',
  plugins: [
    {
      name: 'receipt-only',
      enforce: 'pre',
      resolveId(id) {
        if (id === '../compiled/reference.mjs') return '\0projection';
      },
      load(id) {
        if (id === '\0projection') return projection;
      },
    },
  ],
  build: {
    ssr: entry,
    target: 'es2023',
    minify: 'esbuild',
    write: false,
    copyPublicDir: false,
    rollupOptions: { output: { entryFileNames: 'standalone.mjs', inlineDynamicImports: true } },
  },
});
const [chunk] = output;
if (output.length !== 1 || chunk.imports.length || chunk.dynamicImports.length)
  throw Error('External dependencies in standalone build');
const included = Object.entries(chunk.modules)
  .filter(([, m]) => m.renderedLength > 0)
  .map(([id, m]) => [path.relative(process.cwd(), id).replaceAll('\\', '/'), m.renderedLength]);
const forbidden = included.filter(([name]) =>
  /(?:^src\/(?:data|core\/compiler)\/|tools\/wasm-battle\/(?:compiled\/reference|bridge\/(?:plan|commands))|combatRuntimeAssembly|combatFramePipeline|scenarioSimulationService|standardPlayerDamageEnvironment|playerDamageOperationExecutor)/i.test(
    name,
  ),
);
if (forbidden.length)
  throw Error('Simulation dependency: ' + JSON.stringify(forbidden.slice(0, 10)));
fs.mkdirSync(root + '/compiled', { recursive: true });
fs.writeFileSync(root + '/compiled/standalone.mjs', chunk.code);
fs.writeFileSync(root + '/compiled/included.json', JSON.stringify(included.toSorted(), null, 2));
console.log(
  'Standalone',
  Buffer.byteLength(chunk.code),
  'bytes,',
  included.length,
  'modules, no external imports',
);
