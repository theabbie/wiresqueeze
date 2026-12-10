import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { compression } from '../../dist/js/wiresqueeze.js';

const schema = JSON.stringify({
  type: 'object',
  properties: { color: { enum: ['red', 'green', 'blue'] }, count: { type: 'integer' } },
  required: ['color', 'count'], additionalProperties: false,
});
const codec = compression.createCodec(schema, undefined);
const valid = '{"color":"red","count":42}';
const invalid = '{"color":"purple","count":123456}';
for (const json of [valid, invalid]) {
  const { data, stats } = codec.encodeWithStats(json);
  assert.equal(codec.decode(data), json);
  assert.deepEqual(codec.encode(json), data);
  if (json === invalid) assert.equal(stats.resyncEvents, 1n);
  console.log(`${json}: ${data.length} bytes;`, stats);
}
const strict = compression.createCodec(schema, { strict: true, maxBytes: 1024 });
assert.equal(strict.decode(strict.encode(valid)), valid);
assert.throws(() => strict.encode(invalid), e => e.payload?.kind === 'schema-violation' && e.payload.offset === 10n);
assert.throws(() => codec.encode('{'), e => e.payload?.kind === 'invalid-json');
const broken = codec.encode(valid);
broken[0] = 255;
assert.throws(() => codec.decode(broken), e => e.payload?.kind === 'corrupt-data');
assert.throws(() => codec.decode(new Uint8Array([2, 128])), e => e.payload?.kind === 'corrupt-data');
assert.throws(() => codec.decode(new Uint8Array([2, 128, 0, 0, 0, 0, 0])), e => e.payload?.kind === 'corrupt-data');
const regex = compression.createConstrainedCodec({ tag: 'regex', val: 'a*' }, undefined);
for (const [size, prefix] of [[0, [2, 0]], [127, [2, 127]], [128, [2, 128, 1]]]) {
  const text = 'a'.repeat(size);
  const frame = regex.encode(text);
  assert.deepEqual(Array.from(frame.slice(0, prefix.length)), prefix);
  assert.equal(regex.decode(frame), text);
}
regex[Symbol.dispose]();
const generic = compression.createCodec('{}', undefined);
for (const json of [' "Hello 世界 🦀"\n', '"\\u4e16\\u754c"', '[true, null, 12, {}, []]']) {
  assert.equal(generic.decode(generic.encode(json)), json);
}
// A fixed native-generated vector must be identical in Wasm in both directions.
const fixture = JSON.parse(readFileSync(new URL('../../tests/fixtures/cross-platform.json', import.meta.url)));
const fixtureCodec = compression.createCodec(fixture.schema, undefined);
const bytes = new Uint8Array(Buffer.from(fixture.hex, 'hex'));
assert.equal(fixtureCodec.decode(bytes), fixture.json);
assert.deepEqual(fixtureCodec.encode(fixture.json), bytes);
for (const resource of [codec, strict, generic, fixtureCodec]) resource[Symbol.dispose]();
console.log('Wasm codec tests passed: recovery, strict errors, Unicode, compact framing, native compatibility, disposal.');
