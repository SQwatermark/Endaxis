import { cpSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { compileKernel } from '../../build.mjs';
import { openKernel } from '../../wire.mjs';

// 每个小入口在独立目录内编译，避免与完整构建或并发运行的其他测试相互覆盖。
export async function compareKernel(code, { translatedOnly = false, types } = {}) {
  const { kernel } = await import(
    'data:text/javascript;base64,' + Buffer.from(code).toString('base64')
  );
  const root = mkdtempSync(path.join(tmpdir(), 'endaxis-kernel-'));
  try {
    cpSync(path.resolve(import.meta.dirname, '../../../shared'), path.join(root, 'shared'), {
      recursive: true,
    });
    cpSync(path.resolve(import.meta.dirname, '../../native'), path.join(root, 'aot/native'), {
      recursive: true,
    });
    const { module, stats } = compileKernel(code, { root, translatedOnly, types });
    return [kernel(null), openKernel(module, null), stats];
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}
