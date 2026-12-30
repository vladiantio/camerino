import { spawnSync } from 'node:child_process';
import {
  existsSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
} from 'node:fs';
import { dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const dist = join(root, 'dist');
const temp = join(root, '.check-dist');

if (!existsSync(dist)) {
  console.error('web/dist is missing; run pnpm build first.');
  process.exit(1);
}

rmSync(temp, { recursive: true, force: true });
const result = spawnSync(
  process.platform === 'win32' ? 'pnpm.cmd' : 'pnpm',
  ['exec', 'vite', 'build', '--outDir', '.check-dist', '--emptyOutDir'],
  { cwd: root, stdio: 'inherit' },
);
if (result.status !== 0) {
  rmSync(temp, { recursive: true, force: true });
  process.exit(result.status ?? 1);
}

function listFiles(dir, base = dir) {
  const files = [];
  for (const entry of readdirSync(dir)) {
    const full = join(dir, entry);
    if (statSync(full).isDirectory()) {
      files.push(...listFiles(full, base));
    } else {
      files.push(relative(base, full));
    }
  }
  return files.sort();
}

const expected = listFiles(dist);
const actual = listFiles(temp);
let failed = false;
if (expected.join('\n') !== actual.join('\n')) {
  console.error('Committed web/dist file list differs from a fresh build.');
  console.error('expected:', expected);
  console.error('actual:', actual);
  failed = true;
} else {
  for (const file of expected) {
    const a = readFileSync(join(dist, file));
    const b = readFileSync(join(temp, file));
    if (!a.equals(b)) {
      console.error(`Committed web/dist/${file} is stale; run pnpm build.`);
      failed = true;
    }
  }
}
rmSync(temp, { recursive: true, force: true });
if (failed) {
  process.exit(1);
}
console.log('web/dist is up to date.');
