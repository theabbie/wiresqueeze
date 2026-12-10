import assert from 'node:assert/strict';
import { createReadStream, readFileSync, writeFileSync } from 'node:fs';
import { createInterface } from 'node:readline';
import { join } from 'node:path';
import { compression } from '../dist/js/wiresqueeze.js';

const output = process.env.STRESS_OUTPUT ?? 'target/stress';
const lines = createInterface({ input: createReadStream(join(output, 'samples.jsonl')), crlfDelay: Infinity });
let currentCase;
let codecs = [];
let samples = 0;
let bytes = 0;
let context;
writeFileSync(join(output, 'wasm-report.json'), JSON.stringify({ status: 'running' }));
function dispose() { for (const codec of codecs) codec[Symbol.dispose](); codecs = []; }
try {
  for await (const line of lines) {
    context = JSON.parse(line);
    if (currentCase !== context.case) {
      dispose();
      currentCase = context.case;
      const schema = JSON.stringify(context.schema);
      codecs = [compression.createCodec(schema, undefined), compression.createCodec(schema, { strict: true, maxBytes: 16 * 1024 * 1024 })];
    }
    for (const [index, mode] of ['forgiving', 'strict'].entries()) {
      const codec = codecs[index];
      const native = new Uint8Array(Buffer.from(context[`${mode}_hex`], 'hex'));
      assert.equal(codec.decode(native), context.json, `${mode} native -> Wasm decode`);
      const encoded = codec.encode(context.json);
      assert.deepEqual(encoded, native, `${mode} native/Wasm byte identity`);
      assert.equal(codec.decode(encoded), context.json, `${mode} Wasm round trip`);
    }
    samples++;
    bytes += Buffer.byteLength(context.json);
    if (samples % 512 === 0) {
      writeFileSync(join(output, 'wasm-report.json'), JSON.stringify({ status: 'running', samples, input_bytes: bytes }));
      console.log(`Wasm stress: ${samples} samples checked (${currentCase}).`);
    }
  }
  const nativeReport = JSON.parse(readFileSync(join(output, 'report.json'), 'utf8'));
  assert.equal(nativeReport.status, 'passed');
  assert.equal(samples, nativeReport.rows.reduce((sum, row) => sum + row.samples, 0), 'all native samples replayed');
  const report = { status: 'passed', samples, input_bytes: bytes, modes: ['forgiving', 'strict'] };
  writeFileSync(join(output, 'wasm-report.json'), JSON.stringify(report, null, 2));
  console.log(`Wasm stress passed: ${samples} generated documents, ${bytes} input bytes, both modes match native frames exactly.`);
} catch (error) {
  writeFileSync(join(output, 'wasm-report.json'), JSON.stringify({ status: 'failed', samples, input_bytes: bytes }));
  writeFileSync(join(output, 'wasm-failure.json'), JSON.stringify({ ...context, error: String(error), payload: error.payload }, (_, value) => typeof value === 'bigint' ? value.toString() : value, 2));
  throw error;
} finally { dispose(); }
