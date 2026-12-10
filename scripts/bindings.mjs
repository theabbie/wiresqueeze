import { rmSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
const root = new URL('../', import.meta.url);
rmSync(new URL('dist/js', root), { recursive: true, force: true });
const result = spawnSync(process.execPath, [
  fileURLToPath(new URL('node_modules/@bytecodealliance/jco/dist/jco.js', root)),
  'transpile', 'target/wasm32-wasip2/release/wiresqueeze.wasm',
  '-o', 'dist/js', '--name', 'wiresqueeze',
], { cwd: fileURLToPath(root), stdio: 'inherit' });
if (result.error) throw result.error;
process.exit(result.status ?? 1);
