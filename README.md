# wiresqueeze

![How wiresqueeze works](https://raw.githubusercontent.com/theabbie/wiresqueeze/main/hero.svg)

Schema-guided network payload compression using constrained decoding probability models.
Available as a Rust library and a typed WebAssembly component.

wiresqueeze turns the structure you already know about your data into a probability
model for arithmetic coding. [llguidance](https://github.com/guidance-ai/llguidance)
provides the allowed next bytes; likely bytes cost fewer bits. Initialize a codec
once with a constraint, then reuse it for independent inputs.

- **Exact round trips:** preserves UTF-8 text, whitespace, property order and escape spellings.
- **Two constraint types:** JSON Schema for JSON documents; regex for plain text.
- **Forgiving by default:** nonmatching input remains representable, with bounded recovery for JSON.
- **Optional strict mode:** rejects input outside the compiled constraint.
- **Portable encoding:** native Rust and WebAssembly produce identical frames.

The API and wire format are experimental. Small inputs can grow because every
frame includes a 2–6 byte header. Compression depends on how much the constraint
predicts about the input.

## Rust quick start

Add the published crate to your project:

```toml
[dependencies]
wiresqueeze = "0.2"
```

For development from a checkout, use `wiresqueeze = { path = "../wiresqueeze" }`.

### JSON Schema

```rust
use wiresqueeze::Codec;

fn main() -> Result<(), wiresqueeze::Error> {
    let codec = Codec::new(r#"{
        "type": "object",
        "properties": {
            "color": {"enum": ["red", "green", "blue"]},
            "count": {"type": "integer"}
        },
        "required": ["color", "count"],
        "additionalProperties": false
    }"#)?;

    let input = r#"{"color":"red","count":42}"#;
    let compressed = codec.encode(input)?;
    assert_eq!(codec.decode(&compressed)?, input);

    // Forgiving mode also preserves valid JSON that breaks the schema.
    let unexpected = r#"{"color":"purple","count":42}"#;
    assert_eq!(codec.decode(&codec.encode(unexpected)?)?, unexpected);
    Ok(())
}
```

### Plain regex

```rust
use wiresqueeze::{Codec, Constraint, Options};

fn main() -> Result<(), wiresqueeze::Error> {
    let codec = Codec::from_regex(r"[A-Z]{2}-[0-9]{4}")?;
    let input = "AB-1234";
    assert_eq!(codec.decode(&codec.encode(input)?)?, input);

    let strict = Codec::from_constraint(
        Constraint::Regex(r"[A-Z]{2}-[0-9]{4}"),
        Options { strict: true, ..Options::default() },
    )?;
    assert!(strict.encode("AB-x234").is_err());
    Ok(())
}
```

Regex patterns match the **whole input**, with no implicit surrounding whitespace.
Pass the pattern directly, without `/.../` delimiters. Input is raw UTF-8 text,
including empty strings; it need not be JSON. Patterns use llguidance's internal
regex engine, not JavaScript or PCRE semantics. Unsupported syntax, including
lookaround and backreferences, produces `InvalidRegex` at initialization.

### API

| Constructor | Constraint | Settings |
|---|---|---|
| `Codec::new(schema)` | JSON Schema | Defaults |
| `Codec::with_options(schema, options)` | JSON Schema | Explicit |
| `Codec::from_regex(pattern)` | Regex | Defaults |
| `Codec::from_constraint(constraint, options)` | `Constraint::JsonSchema` or `Constraint::Regex` | Explicit |

`encode(&str)` returns `Vec<u8>`; `decode(&[u8])` returns the original `String`.
`encode_with_stats(&str)` returns encoded bytes and prediction/recovery statistics.
Each call starts from the compiled initial state, so an earlier input or error
does not affect subsequent calls. The constraint is compiled during construction;
its source string does not need to outlive the codec.

`Options` defaults to `strict: false` and `max_bytes: 16 * 1024 * 1024`.
Errors expose a typed `ErrorKind`, a message and an optional UTF-8 byte offset.

## WebAssembly

Build the component and generate JavaScript/TypeScript bindings:

```sh
bash scripts/setup.sh
npm run build:wasm
npm run bindings
```

Outputs:

- `target/wasm32-wasip2/release/wiresqueeze.wasm` — WASI component.
- `dist/js/` — JavaScript bindings, TypeScript declarations and core Wasm.
- [wit/world.wit](wit/world.wit) — language-neutral API definition.

```js
import { compression } from './dist/js/wiresqueeze.js';

const codec = compression.createConstrainedCodec(
  { tag: 'regex', val: '[A-Z]{2}-[0-9]{4}' },
  undefined, // forgiving mode, default size limit
);
try {
  const compressed = codec.encode('AB-1234'); // Uint8Array
  console.log(codec.decode(compressed));     // AB-1234
} finally {
  codec[Symbol.dispose]();
}
```

For JSON, use `{ tag: 'json-schema', val: JSON.stringify(schema) }` or the
convenience factory `compression.createCodec(schemaText, undefined)`.
For strict mode, pass `{ strict: true, maxBytes: 16 * 1024 * 1024 }` as settings.
Failures throw an error whose `payload` contains `kind`, `message` and optional
`offset` (`bigint`).

The WIT interface exposes managed codec resources, strings and byte arrays;
bindings handle allocation and resource handles. Dispose a codec after use.
JavaScript consumers need `@bytecodealliance/preview2-shim`, supplied by the
project's jco installation. The npm tooling is private build tooling, not a
published npm package.

Other languages need a component-capable runtime and bindings for the WIT
interface. Node.js is the tested foreign-language host. Browser integration and
other hosts are not yet verified.

## Sending compressed data over an API

Send the encoded `Uint8Array` directly as the request body. HTTP transports binary
bytes without requiring JSON serialization or base64:

```js
// Client: codec is initialized with the endpoint's agreed schema and options.
const encoded = codec.encode(JSON.stringify(data));

const response = await fetch('/api/ingest', {
  method: 'POST',
  headers: {
    'Content-Type': 'application/octet-stream',
    'X-Schema-Version': 'orders-v1',
  },
  body: encoded,
});
if (!response.ok) throw new Error(`Upload failed: ${response.status}`);
```

On a backend with a Fetch-style `Request`, read the raw body and decode it:

```js
// Select a preconfigured codec for the accepted schema version.
if (request.headers.get('X-Schema-Version') !== 'orders-v1') {
  return new Response('Unsupported schema version', { status: 400 });
}
const encoded = new Uint8Array(await request.arrayBuffer());
const originalJson = codec.decode(encoded);
const data = JSON.parse(originalJson);
```

Both sides must use the same constraint, mode and compatible codec version. Bind
these to an endpoint or an agreed schema version; the schema does not need to
travel with every request. The backend may use the native Rust library or the
Wasm component. With regex constraints, use the decoded text directly rather than
calling `JSON.parse`.

Configure the route to accept a raw binary body instead of running it through JSON
body middleware. Handle typed decoding errors as invalid requests and enforce an
HTTP body-size limit before buffering, as well as the codec's decoded-size limit.
For browser calls across origins, configure CORS for the binary content type and
schema-version header. This transport example assumes an initialized codec;
browser component hosting itself is not yet verified.

Do not call `JSON.stringify(encoded)` or convert it to an array of numbers. Base64
adds roughly 33% to the binary payload, so reserve it for transports that require
text. Sending the bytes directly preserves the compression benefit. Small inputs
can still expand because of the 2–6 byte frame header; compare actual encoded and
original byte lengths for your workload.

## Strict and forgiving modes

| Input constraint | Strict mode | Forgiving mode (default) |
|---|---|---|
| JSON Schema | Rejects deviations and incomplete documents | Uses generic JSON prediction during violations and attempts bounded resynchronization |
| Regex | Rejects deviations and incomplete matches | Uses uniform byte probabilities after the first mismatch, through end of input |

### JSON recovery

A generic JSON matcher tracks the actual input alongside the schema matcher.
Checkpoints record schema state at value boundaries. On a violation, the codec
switches to generic JSON prediction. Once the offending value and a structural
delimiter arrive, it searches for a schema-valid **shadow value** that lets the
schema matcher resume. The shadow value changes only the probability model;
it never changes the encoded or decoded text.

If a repair fails, the codec tries an enclosing value or continues generic JSON
prediction. Search is deterministic and bounded: 512 expanded states per attempt,
256 shadow bytes, 64 queued states, 8 branches per expansion, 16 attempts per
input and 64 active value checkpoints. Search exhaustion can reduce compression;
exceeding the checkpoint depth limit returns `LimitExceeded`.

Both JSON modes require valid JSON. Strict mode follows llguidance's supported
schema grammar and serialization rules, not a complete JSON Schema validator.
Property ordering and constrained string escapes can differ from standalone
validator behavior. Unsupported schemas and compilation warnings are rejected;
`x-guidance` settings are reserved by the codec.

### Regex fallback

The first disallowed byte is encoded with a small nonzero probability. All
remaining bytes use uniform probabilities. There is no resynchronization because
arbitrary regex constraints have no JSON value boundaries to use for repair.
Incomplete matches at EOF are also accepted in forgiving mode.

### Statistics

| Field | Meaning |
|---|---|
| `constraint_bytes` | Bytes predicted by the original constraint, including the first mismatch |
| `fallback_bytes` | Bytes predicted by generic JSON or uniform fallback |
| `recovery_events` | Constraint deviations, including incomplete regex matches at EOF |
| `resync_events` | Successful JSON repairs; always zero for regex |

JavaScript bindings expose these as camelCase fields containing `bigint` values.

## Encoding and compatibility

The tokenizer uses one token per byte. With `n` allowed bytes, forgiving mode gives
each disallowed byte frequency 1 and each allowed byte frequency
`floor((32768 - (256 - n)) / n)`. Strict mode uses equal frequencies for allowed
bytes and zero for disallowed bytes. Frequencies are normalized by their actual
sum; an empty forgiving mask uses uniform frequencies.

A 32-bit integer arithmetic coder encodes the sequence. Encoder and decoder
reconstruct the same masks and recovery decisions from the prefix, without
floating-point probabilities or transmitting a model side channel.

Version 0.2 uses a compact frame:

| Field | Size |
|---|---:|
| Format version (`0x02`) | 1 byte |
| Original UTF-8 byte length (unsigned LEB128) | 1–5 bytes |
| Arithmetic-coded payload | Variable |

The complete header is **2 bytes for inputs below 128 bytes**, 3 bytes below
16 KiB, and at most 6 bytes. The payload includes arithmetic termination and
four bytes of decoder lookahead padding. For example, a strict one-character
literal occupies 7 bytes total: a 2-byte header and a 5-byte payload.

Frames contain no hashes, checksums, schema identifiers or mode flags. Both sides
must agree on the constraint, strict setting and compatible codec version outside
the frame. Wrong settings or altered payloads can produce incorrect output without
an error; wiresqueeze does not verify integrity. The decoder still checks framing,
length limits, arithmetic bounds, UTF-8 and applicable grammar acceptance.

**0.2.0 is incompatible with 0.1.0 frames.** Old `WSQ1` frames are rejected; upgrade
both ends together and re-encode any stored inputs before migration. The former
fingerprint mismatch error has been removed from Rust and WIT. Dependency versions
that affect coding are pinned, and native/Wasm fixtures check byte compatibility.
Future coding changes require a new format version. This is an experimental format.

Constraint source text is limited to 1 MiB. The uncompressed input limit defaults
to 16 MiB and can be configured per instance. JSON numbers retain arbitrary
precision. Parser and model complexity limits still apply: recursive chain tests
cover forgiving depths through 63 and strict depths through 127, with typed errors
at the tested boundaries.

## Development

Requires rustup and Node.js 24+ with npm. [rust-toolchain.toml](rust-toolchain.toml)
pins the Rust toolchain, rustfmt, Clippy and the `wasm32-wasip2` target.

```sh
bash scripts/setup.sh
bash scripts/check.sh
cargo run --example codec
bash scripts/stress.sh
```

CI compiles native and Wasm code, runs linting and tests, verifies crate packaging,
and uploads the component, WIT, generated bindings and crate archive.

The stress suite generates JSON by sampling llguidance's allowed next tokens,
validates it independently, checks exact round trips in both modes, and compares
native and Wasm frames and compressed sizes. Default coverage includes:

- 6,272 generated documents across 49 schemas, plus 25 schema rejection cases.
- Self and mutual recursion, directed deep generation, and 38 depth/recovery cases.
- 12 regex patterns with generated text and fixed examples: 888 cross-runtime cases.

The [schema corpus](tests/stress/schemas.json) distinguishes supported keywords,
annotation-only behavior and rejected features. It is not a claim of full JSON
Schema conformance. Tests include Unicode, escapes, whitespace, numeric extremes,
reused instances, malformed framing, truncated arithmetic streams and resource limits.

```sh
# Larger run with a reproducible seed:
STRESS_SAMPLES=1024 STRESS_SEED=12345 bash scripts/stress.sh
# Focus on one JSON generation schema:
STRESS_CASE=string-unicode STRESS_SAMPLES=128 bash scripts/stress.sh
```

Reports and replay inputs are written to `target/stress/` (override with
`STRESS_OUTPUT`). CI attaches them as `wiresqueeze-stress`, including failure
context. Size reports distinguish full frames from arithmetic payloads; small
inputs may expand.

### Viewing stress-test results

Open [CI runs on main](https://github.com/theabbie/wiresqueeze/actions/workflows/ci.yml?query=branch%3Amain)
and select the newest successful run. This link always opens the current run list,
so it remains useful as new commits land. For CLI artifact downloads, authenticate
with `gh auth login`.

1. Open the run's **Summary** for per-schema compressed-size ratios and cross-runtime
   results. A full-frame ratio below 1 means compression; payload ratios exclude
   each frame's actual variable-length header.
2. Open **check → Stress test JSON and regex (native and Wasm)** for detailed logs.
3. Download the **wiresqueeze-stress** artifact for the complete reports and replay
   inputs. Failed runs also upload available reports, including failure context.

[Publish workflow runs](https://github.com/theabbie/wiresqueeze/actions/workflows/publish.yml)
include the same suite under **verify / check** before publication.

To download the newest successful CI run's stress artifact with GitHub CLI:

```sh
run_id=$(gh run list --repo theabbie/wiresqueeze --workflow ci.yml \
  --branch main --status success --limit 1 --json databaseId \
  --jq '.[0].databaseId // empty')
if [ -n "$run_id" ]; then
  gh run download "$run_id" --repo theabbie/wiresqueeze \
    --name wiresqueeze-stress --dir target/stress-download
else
  echo "No successful CI run is available yet."
fi
```

| File | Contents |
|---|---|
| `summary.md` | Per-schema size ratios, sample counts, depth ranges and retries |
| `report.json` | Machine-readable native results and size measurements |
| `coverage.json` | Supported, annotation-only and rejected schema features |
| `wasm-report.json` | Wasm replay status and checked document count |
| `recursion-report.json`, `recursion-wasm-report.json` | Deep-reference, boundary and recovery results |
| `regex-report.json`, `regex-wasm-report.json` | Regex generation, round-trip and error results |
| `samples.jsonl`, `recursion.jsonl`, `regex.jsonl` | Inputs and native frames for replay |
| `*failure.json` | Reproduction context when a test fails |

Run `bash scripts/stress.sh` to produce the same reports locally under
`target/stress/`. Artifacts are retained according to GitHub's retention settings;
local runs remain an option after older artifacts expire.

<details>
<summary>macOS: alternative Wasm linker</summary>

If the bundled `rust-lld` cannot run, install Homebrew's `lld` and set a local,
gitignored override in `.cargo/config.toml`:

```toml
[target.wasm32-wasip2]
rustflags = ["-C", "link-arg=--wasm-ld-path=/opt/homebrew/opt/lld/bin/wasm-ld"]
```

Adjust the path to your Homebrew prefix. Rust's `wasm-component-ld` still builds
the component; this replaces its core-Wasm linker. Linux CI uses the default linker.

</details>

## License

[MIT](LICENSE)
