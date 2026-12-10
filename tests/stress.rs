//! Explicit opt-in stress target. scripts/stress.sh runs it in release mode.
use llguidance::{Matcher, ParserFactory, api::TopLevelGrammar};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{BufWriter, Write},
    path::{Path, PathBuf},
};
use toktrie::ApproximateTokEnv;
use wiresqueeze::{Codec, ErrorKind, Options};

const CORPUS: &str = include_str!("stress/schemas.json");
const DEFAULT_SEED: u64 = 0x57535120261210;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
    fn index(&mut self, size: usize) -> usize {
        (self.next() % size as u64) as usize
    }
}
fn seed_for(seed: u64, id: &str, sample: usize) -> u64 {
    let hash = id.bytes().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    });
    seed ^ hash ^ (sample as u64).wrapping_mul(0x9e3779b97f4a7c15)
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn generator(schema: &Value) -> Result<Matcher, String> {
    let mut schema = if schema == &Value::Bool(true) {
        json!({})
    } else {
        schema.clone()
    };
    schema
        .as_object_mut()
        .ok_or("generator requires object or true schema")?
        .insert(
            "x-guidance".into(),
            json!({
                "json_allow_general_unicode_escapes": true, "whitespace_flexible": true,
                "lenient": false, "coerce_one_of": false,
            }),
        );
    let mut factory = ParserFactory::new_simple(&ApproximateTokEnv::single_byte_env())
        .map_err(|e| e.to_string())?;
    factory.quiet();
    let mut matcher =
        Matcher::new(factory.create_parser(TopLevelGrammar::from_json_schema(schema)));
    if let Some(error) = matcher.get_error() {
        return Err(error);
    }
    let warnings = matcher.grammar_warnings();
    if !warnings.is_empty() {
        return Err(warnings.join("; "));
    }
    Ok(matcher)
}

/// Every emitted byte is selected from the live mask. Closing bias only
/// reweights allowed tokens; it never completes JSON by hand or edits a sample.
fn generate(template: &Matcher, seed: u64, cap: usize) -> Result<(String, usize), String> {
    let eos = template
        .tok_env()
        .map_err(|e| e.to_string())?
        .tok_trie()
        .eos_token();
    let mut rng = Rng(seed);
    let mut last = Vec::new();
    for attempt in 0..8 {
        let mut matcher = template.clone();
        let mut bytes = Vec::new();
        for step in 0..=cap {
            let mask = matcher
                .compute_mask_or_eos()
                .map_err(|e| format!("mask failed at {step}: {e}; prefix_hex={}", hex(&bytes)))?;
            let mut choices: Vec<u32> = (0..256).filter(|&id| mask.is_allowed(id)).collect();
            if mask.is_allowed(eos) {
                choices.push(eos);
            }
            if choices.is_empty() {
                return Err(format!("empty next-token mask; prefix_hex={}", hex(&bytes)));
            }
            let token = if step == cap {
                if mask.is_allowed(eos) {
                    eos
                } else {
                    break;
                }
            } else if step >= 128 && rng.index(4) != 0 {
                let closing: Vec<u32> = [eos, u32::from(b'"'), u32::from(b']'), u32::from(b'}')]
                    .into_iter()
                    .filter(|&id| mask.is_allowed(id))
                    .collect();
                if closing.is_empty() {
                    choices[rng.index(choices.len())]
                } else {
                    closing[rng.index(closing.len())]
                }
            } else {
                choices[rng.index(choices.len())]
            };
            if token == eos {
                return String::from_utf8(bytes)
                    .map(|s| (s, attempt))
                    .map_err(|e| format!("generator emitted non-UTF8: {e}"));
            }
            bytes.push(token as u8);
            matcher.consume_token(token).map_err(|e| {
                format!(
                    "allowed token failed consumption: {e}; prefix_hex={}",
                    hex(&bytes)
                )
            })?;
        }
        last = bytes;
    }
    Err(format!(
        "generation exhausted 8 attempts of {cap} bytes; prefix_hex={}",
        hex(&last)
    ))
}

// Deliberately reach deep branches rather than hoping unbiased sampling does so.
// Fixed structural tokens are still checked/consumed through llguidance's mask;
// boolean alternatives are sampled from the mask using the per-sample RNG.
fn generate_deep_chain(
    template: &Matcher,
    seed: u64,
    depth: usize,
    mutual: bool,
) -> Result<String, String> {
    let mut matcher = template.clone();
    let mut bytes = Vec::new();
    let mut rng = Rng(seed);
    fn emit(matcher: &mut Matcher, bytes: &mut Vec<u8>, fragment: &[u8]) -> Result<(), String> {
        for &byte in fragment {
            let mask = matcher.compute_mask_or_eos().map_err(|e| e.to_string())?;
            if !mask.is_allowed(u32::from(byte)) {
                return Err(format!(
                    "deep generator byte {byte} disallowed at {}",
                    bytes.len()
                ));
            }
            matcher
                .consume_token(u32::from(byte))
                .map_err(|e| e.to_string())?;
            bytes.push(byte);
        }
        Ok(())
    }
    for level in 0..depth {
        if mutual {
            let tag = if level % 2 == 0 { "A" } else { "B" };
            emit(
                &mut matcher,
                &mut bytes,
                format!(r#"{{"kind":"{tag}","value":"#).as_bytes(),
            )?;
        } else {
            emit(&mut matcher, &mut bytes, br#"{"value":"#)?;
        }
        let mask = matcher.compute_mask_or_eos().map_err(|e| e.to_string())?;
        let choices: Vec<&[u8]> = [b"true".as_slice(), b"false".as_slice()]
            .into_iter()
            .filter(|word| mask.is_allowed(u32::from(word[0])))
            .collect();
        if choices.len() != 2 {
            return Err("deep generator expected both boolean alternatives".into());
        }
        emit(&mut matcher, &mut bytes, choices[rng.index(choices.len())])?;
        emit(&mut matcher, &mut bytes, br#","next":"#)?;
    }
    emit(&mut matcher, &mut bytes, b"null")?;
    emit(&mut matcher, &mut bytes, &vec![b'}'; depth])?;
    if !matcher.is_accepting().map_err(|e| e.to_string())? {
        return Err("deep generator did not finish the grammar".into());
    }
    String::from_utf8(bytes).map_err(|e| e.to_string())
}

fn container_depth(value: &Value) -> usize {
    let mut stack = vec![(value, 0usize)];
    let mut maximum = 0;
    while let Some((value, depth)) = stack.pop() {
        match value {
            Value::Object(map) => {
                maximum = maximum.max(depth + 1);
                stack.extend(map.values().map(|child| (child, depth + 1)));
            }
            Value::Array(array) => {
                maximum = maximum.max(depth + 1);
                stack.extend(array.iter().map(|child| (child, depth + 1)));
            }
            _ => {}
        }
    }
    maximum
}

fn payload_len(frame: &[u8]) -> usize {
    assert_eq!(frame[0], 2);
    let length_bytes = frame[1..].iter().position(|byte| byte & 0x80 == 0).unwrap() + 1;
    frame.len() - 1 - length_bytes
}

#[derive(Default)]
struct Totals {
    samples: usize,
    input: usize,
    forgiving: usize,
    strict: usize,
    payload_forgiving: usize,
    payload_strict: usize,
    retries: usize,
    min: usize,
    max: usize,
    unique: BTreeSet<String>,
    min_depth: usize,
    max_depth: usize,
}
impl Totals {
    fn record(&mut self, input: &str, soft: &[u8], hard: &[u8], retries: usize, depth: usize) {
        self.samples += 1;
        self.input += input.len();
        self.forgiving += soft.len();
        self.strict += hard.len();
        self.payload_forgiving += payload_len(soft);
        self.payload_strict += payload_len(hard);
        self.retries += retries;
        if self.samples == 1 {
            self.min = input.len();
            self.min_depth = depth;
        }
        self.min = self.min.min(input.len());
        self.max = self.max.max(input.len());
        self.unique.insert(input.to_owned());
        self.min_depth = self.min_depth.min(depth);
        self.max_depth = self.max_depth.max(depth);
    }
    fn value(&self) -> Value {
        json!({
            "samples":self.samples,"input_bytes":self.input,"forgiving_frame_bytes":self.forgiving,"strict_frame_bytes":self.strict,
            "forgiving_payload_bytes":self.payload_forgiving,"strict_payload_bytes":self.payload_strict,
            "forgiving_frame_ratio":ratio(self.forgiving,self.input),"strict_frame_ratio":ratio(self.strict,self.input),
            "forgiving_payload_ratio":ratio(self.payload_forgiving,self.input),"strict_payload_ratio":ratio(self.payload_strict,self.input),
            "generation_cap_retries":self.retries,"min_input_bytes":self.min,"max_input_bytes":self.max,"unique_documents":self.unique.len(),
            "min_container_depth":self.min_depth,"max_container_depth":self.max_depth,
        })
    }
}
fn ratio(bytes: usize, input: usize) -> f64 {
    if input == 0 {
        0.0
    } else {
        bytes as f64 / input as f64
    }
}

fn write_report(
    dir: &Path,
    seed: u64,
    samples: usize,
    rows: &[Value],
    rejected: &[Value],
    failure: Option<&Value>,
    finished: bool,
) {
    let report = json!({"status":if failure.is_some(){"failed"}else if finished{"passed"}else{"running"},"seed":seed.to_string(),"samples_per_schema":samples,"rows":rows,"rejections":rejected,"failure":failure,
        "notes":["Ratios are compressed/original; below 1 means smaller.","Frame includes a 2–6 byte version/length header; payload includes arithmetic termination.","Coverage is representative of pinned llguidance support, not full JSON Schema conformance.","Generator samples allowed byte tokens, with closing bias after 128 bytes and at most 8 budget retries. Validation failures are never retried or discarded."]});
    fs::write(
        dir.join("report.json"),
        serde_json::to_vec_pretty(&report).unwrap(),
    )
    .unwrap();
    let mut markdown = format!(
        "# wiresqueeze stress test\n\nStatus: **{}**. Seed: `{seed}`. Requested samples/schema: {samples}.\n\nRatios are compressed/original (lower is better); full frames include the actual 2–6 byte version/length header.\n\n| Schema | Samples | Input bytes | Forgiving frame ratio | Strict frame ratio | Forgiving payload ratio | Unique | Depth range | Cap retries |\n|---|---:|---:|---:|---:|---:|---:|---:|---:|\n",
        report["status"].as_str().unwrap()
    );
    for row in rows {
        markdown.push_str(&format!(
            "| {} | {} | {} | {:.3} | {:.3} | {:.3} | {} | {}–{} | {} |\n",
            row["id"].as_str().unwrap(),
            row["samples"],
            row["input_bytes"],
            row["forgiving_frame_ratio"].as_f64().unwrap(),
            row["strict_frame_ratio"].as_f64().unwrap(),
            row["forgiving_payload_ratio"].as_f64().unwrap(),
            row["unique_documents"],
            row["min_container_depth"],
            row["max_container_depth"],
            row["generation_cap_retries"]
        ));
    }
    let input: u64 = rows.iter().filter_map(|r| r["input_bytes"].as_u64()).sum();
    let soft: u64 = rows
        .iter()
        .filter_map(|r| r["forgiving_frame_bytes"].as_u64())
        .sum();
    let hard: u64 = rows
        .iter()
        .filter_map(|r| r["strict_frame_bytes"].as_u64())
        .sum();
    markdown.push_str(&format!("\nTotals: {input} original bytes → {soft} forgiving / {hard} strict frame bytes.\n\nChecked rejection cases: {}.\n", rejected.len()));
    if let Some(failure) = failure {
        markdown.push_str(&format!(
            "\nFailure details and reproduction seed: `failure.json`.\n\n```json\n{}\n```\n",
            serde_json::to_string_pretty(failure).unwrap()
        ));
    }
    fs::write(dir.join("summary.md"), markdown).unwrap();
}

fn coverage_check(corpus: &Value) {
    let mut ids = BTreeSet::new();
    for group in ["positive", "negative"] {
        for case in corpus[group].as_array().unwrap() {
            let id = case["id"].as_str().unwrap();
            assert!(ids.insert(id), "duplicate case {id}");
            for feature in case["features"].as_array().unwrap() {
                assert!(
                    corpus["coverage"][feature.as_str().unwrap()]["cases"]
                        .as_array()
                        .unwrap()
                        .contains(&Value::String(id.into()))
                );
            }
        }
    }
    // Fixed 2020-12 vocabulary inventory: every keyword must have an explicit status.
    for keyword in "$id $schema $ref $anchor $dynamicRef $dynamicAnchor $vocabulary $comment $defs prefixItems items contains additionalProperties properties patternProperties dependentSchemas propertyNames if then else allOf anyOf oneOf not type const enum multipleOf maximum exclusiveMaximum minimum exclusiveMinimum maxLength minLength pattern maxItems minItems uniqueItems maxContains minContains maxProperties minProperties required dependentRequired unevaluatedItems unevaluatedProperties title description default deprecated readOnly writeOnly examples format contentEncoding contentMediaType contentSchema".split_whitespace() {
        assert!(corpus["coverage"].get(keyword).is_some(),"missing coverage classification for {keyword}");
    }
    for (_, coverage) in corpus["coverage"].as_object().unwrap() {
        for id in coverage["cases"].as_array().unwrap() {
            assert!(ids.contains(id.as_str().unwrap()));
        }
    }
}

#[test]
fn corpus_has_explicit_keyword_coverage() {
    coverage_check(&serde_json::from_str(CORPUS).unwrap());
}

#[test]
#[ignore = "run scripts/stress.sh for deterministic native + Wasm stress testing"]
fn generated_schema_roundtrips() {
    let seed_text = std::env::var("STRESS_SEED").unwrap_or_else(|_| DEFAULT_SEED.to_string());
    let seed = if let Some(hex) = seed_text.strip_prefix("0x") {
        u64::from_str_radix(hex, 16)
    } else {
        seed_text.parse()
    }
    .expect("STRESS_SEED must be a u64");
    let samples: usize = std::env::var("STRESS_SAMPLES")
        .unwrap_or_else(|_| "128".into())
        .parse()
        .expect("STRESS_SAMPLES must be an integer");
    assert!((1..=10000).contains(&samples));
    let filter = std::env::var("STRESS_CASE").ok();
    let dir =
        PathBuf::from(std::env::var("STRESS_OUTPUT").unwrap_or_else(|_| "target/stress".into()));
    fs::create_dir_all(&dir).unwrap();
    // Remove only stale files owned by this harness, preserving unrelated output.
    for file in ["failure.json", "wasm-failure.json", "wasm-report.json"] {
        let _ = fs::remove_file(dir.join(file));
    }
    let mut vectors = BufWriter::new(File::create(dir.join("samples.jsonl")).unwrap());
    let corpus: Value = serde_json::from_str(CORPUS).unwrap();
    coverage_check(&corpus);
    fs::write(
        dir.join("coverage.json"),
        serde_json::to_vec_pretty(&corpus["coverage"]).unwrap(),
    )
    .unwrap();
    let mut rows = Vec::new();
    let mut rejected = Vec::new();
    let mut context = json!({"seed":seed.to_string()});
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<(), String> {
        for case in corpus["negative"].as_array().unwrap() {
            if filter
                .as_ref()
                .is_some_and(|id| id != case["id"].as_str().unwrap())
            {
                continue;
            }
            context = json!({"seed":seed.to_string(),"case":case["id"],"schema":case["schema"],"phase":"expected-rejection"});
            let mut errors = Vec::new();
            for strict in [false, true] {
                match Codec::with_options(&case["schema"].to_string(),Options{strict,..Options::default()}) {
                    Err(e) if e.kind==ErrorKind::InvalidSchema => { errors.push(json!({"strict":strict,"error":e.to_string()})); },
                    Err(e) => return Err(format!("unexpected rejection kind: {e}")),
                    Ok(_) => return Err("schema expected to be rejected was accepted; review coverage classification".into()),
                }
            }
            rejected.push(json!({"id":case["id"],"status":"rejected-as-expected","errors":errors}));
        }
        for case in corpus["positive"].as_array().unwrap() {
            let id = case["id"].as_str().unwrap();
            if filter.as_ref().is_some_and(|wanted| wanted != id) {
                continue;
            }
            context = json!({"seed":seed.to_string(),"case":id,"schema":case["schema"],"phase":"initialization"});
            let schema = &case["schema"];
            let validator = jsonschema::options()
                .with_draft(if case["draft"] == "draft7" {
                    jsonschema::Draft::Draft7
                } else {
                    jsonschema::Draft::Draft202012
                })
                .should_validate_formats(true)
                .build(schema)
                .map_err(|e| format!("validator initialization: {e}"))?;
            let generator = generator(schema)?;
            let soft = Codec::new(&schema.to_string()).map_err(|e| e.to_string())?;
            let hard = Codec::with_options(
                &schema.to_string(),
                Options {
                    strict: true,
                    ..Options::default()
                },
            )
            .map_err(|e| e.to_string())?;
            let mut totals = Totals::default();
            for sample in 0..samples {
                let sample_seed = seed_for(seed, id, sample);
                context = json!({"seed":seed.to_string(),"sample_seed":sample_seed.to_string(),"case":id,"sample":sample,"schema":schema,"phase":"generation"});
                let target_depth = case["generation"]["depths"].as_array().map(|depths| depths[sample % depths.len()].as_u64().unwrap() as usize);
                context["target_depth"] = json!(target_depth);
                let (text, retries) = if let Some(depth) = target_depth {
                    (generate_deep_chain(&generator, sample_seed, depth, case["generation"]["chain"] == "mutual")?, 0)
                } else {
                    generate(&generator, sample_seed, case["max_bytes"].as_u64().unwrap() as usize)?
                };
                context["json"] = json!(text);
                context["phase"] = json!("independent-validation");
                let value: Value = serde_json::from_str(&text)
                    .map_err(|e| format!("generated invalid JSON: {e}"))?;
                let depth = container_depth(&value);
                if target_depth.is_some_and(|target| target != depth) { return Err("generated depth differs from requested depth".into()); }
                validator
                    .validate(&value)
                    .map_err(|e| format!("generated JSON violates schema: {e}"))?;
                let mut frames = Vec::new();
                for (mode, codec) in [("forgiving", &soft), ("strict", &hard)] {
                    context["phase"] = json!(format!("{mode}-roundtrip"));
                    let encoded = codec.encode_with_stats(&text).map_err(|e| e.to_string())?;
                    if encoded.stats.recovery_events != 0 || encoded.stats.fallback_bytes != 0 {
                        return Err("schema-generated document unexpectedly used recovery".into());
                    }
                    let decoded = codec.decode(&encoded.data).map_err(|e| e.to_string())?;
                    if decoded != text {
                        return Err("decoded UTF-8 bytes differ from generated input".into());
                    }
                    let decoded_value: Value =
                        serde_json::from_str(&decoded).map_err(|e| e.to_string())?;
                    validator
                        .validate(&decoded_value)
                        .map_err(|e| format!("decoded JSON violates schema: {e}"))?;
                    if codec.encode(&text).map_err(|e| e.to_string())? != encoded.data {
                        return Err("encoding changed on repeated call".into());
                    }
                    frames.push(encoded.data);
                }
                totals.record(&text, &frames[0], &frames[1], retries, depth);
                writeln!(vectors,"{}",json!({"case":id,"sample":sample,"sample_seed":sample_seed.to_string(),"container_depth":depth,"schema":schema,"json":text,"forgiving_hex":hex(&frames[0]),"strict_hex":hex(&frames[1])})).map_err(|e|e.to_string())?;
            }
            let mut row = totals.value();
            row["id"] = json!(id);
            row["features"] = case["features"].clone();
            row["note"] = case["note"].clone();
            row["generation"] = case.get("generation").cloned().unwrap_or(json!({"strategy":"random-mask"}));
            println!(
                "{id}: {} samples, {} input bytes, frame ratios forgiving={:.3} strict={:.3}, cap retries={}",
                totals.samples,
                totals.input,
                ratio(totals.forgiving, totals.input),
                ratio(totals.strict, totals.input),
                totals.retries
            );
            rows.push(row);
            vectors.flush().map_err(|e| e.to_string())?;
            write_report(&dir, seed, samples, &rows, &rejected, None, false);
        }
        if rows.is_empty() && rejected.is_empty() {
            return Err("STRESS_CASE matched no case".into());
        }
        Ok(())
    })).unwrap_or_else(|panic| {
        let message = panic.downcast_ref::<String>().map(String::as_str)
            .or_else(|| panic.downcast_ref::<&str>().copied()).unwrap_or("non-string panic");
        Err(format!("panic while stress testing: {message}"))
    });
    vectors.flush().unwrap();
    let failure = result.err().map(|error| {
        context["error"] = json!(error);
        context["reproduce"] = json!(format!(
            "STRESS_CASE={} STRESS_SAMPLES={} STRESS_SEED={} bash scripts/stress.sh",
            context["case"].as_str().unwrap_or(""),
            context["sample"].as_u64().map_or(1, |s| s + 1),
            seed
        ));
        context
    });
    if let Some(failure) = &failure {
        fs::write(
            dir.join("failure.json"),
            serde_json::to_vec_pretty(failure).unwrap(),
        )
        .unwrap();
    }
    write_report(
        &dir,
        seed,
        samples,
        &rows,
        &rejected,
        failure.as_ref(),
        true,
    );
    assert!(
        failure.is_none(),
        "stress failure: {}",
        failure.unwrap_or(Value::Null)
    );
}
