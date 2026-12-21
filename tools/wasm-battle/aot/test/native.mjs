import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';

test('Rust 战斗规则、对象回收和切面复制', t => {
  const output = mkdtempSync(path.join(tmpdir(), 'endaxis-native-tests-'));
  const binary = path.join(output, process.platform === 'win32' ? 'kernel.exe' : 'kernel');
  try {
    execFileSync(
      process.env.RUSTC ?? 'rustc',
      [
        '--edition=2021',
        '--test',
        '-A',
        'dead_code',
        path.resolve(import.meta.dirname, '../native/lib.rs'),
        '-o',
        binary,
      ],
      { windowsHide: true },
    );
    const log = execFileSync(binary, [], { windowsHide: true, encoding: 'utf8' });
    t.diagnostic(log.trim().split('\n').at(-1));
  } finally {
    rmSync(output, { recursive: true, force: true });
  }
});
