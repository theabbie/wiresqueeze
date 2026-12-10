import assert from 'node:assert/strict';
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { compression } from '../dist/js/wiresqueeze.js';
const output = process.env.STRESS_OUTPUT ?? 'target/stress';
const nativeReport = JSON.parse(readFileSync(join(output, 'regex-report.json'), 'utf8'));
assert.equal(nativeReport.status, 'passed');
for (const pattern of ['[', '(?=a)a', String.raw`(a)\1`]) {
  assert.throws(() => compression.createConstrainedCodec({ tag: 'regex', val: pattern }, undefined), e => e.payload?.kind === 'invalid-regex');
}
const resources = new Map();
let context;
let checked = 0;
try {
  for (const line of readFileSync(join(output, 'regex.jsonl'), 'utf8').trim().split('\n')) {
    context = JSON.parse(line);
    const key = JSON.stringify([context.pattern, context.strict]);
    if (!resources.has(key)) resources.set(key, compression.createConstrainedCodec({ tag: 'regex', val: context.pattern }, { strict: context.strict, maxBytes: 16 * 1024 * 1024 }));
    const codec = resources.get(key);
    if (context.expected_error) {
      assert.throws(() => codec.encode(context.text), e => e.payload?.kind === context.expected_error && (e.payload.offset ?? null) === (context.expected_offset === null ? null : BigInt(context.expected_offset)));
    } else {
      const native = new Uint8Array(Buffer.from(context.hex, 'hex'));
      assert.equal(codec.decode(native), context.text);
      const result = codec.encodeWithStats(context.text);
      assert.deepEqual(result.data, native);
      assert.equal(result.stats.recoveryEvents, BigInt(context.recovery_events));
      assert.equal(result.stats.resyncEvents, 0n);
      assert.equal(result.stats.fallbackBytes, BigInt(context.fallback_bytes));
      assert.equal(codec.decode(result.data), context.text);
    }
    checked++;
  }
  assert.equal(checked, nativeReport.cases);
  writeFileSync(join(output, 'regex-wasm-report.json'), JSON.stringify({ status: 'passed', checked }, null, 2));
  console.log(`Wasm regex passed: ${checked} generated/fixed cases, strict errors and forgiving fallback.`);
} catch (error) {
  writeFileSync(join(output, 'regex-wasm-report.json'), JSON.stringify({ status: 'failed', checked }));
  writeFileSync(join(output, 'regex-wasm-failure.json'), JSON.stringify({ ...context, error: String(error), payload: error.payload }, (_, value) => typeof value === 'bigint' ? value.toString() : value, 2));
  throw error;
} finally { for (const resource of resources.values()) resource[Symbol.dispose](); }
