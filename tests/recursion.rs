//! Deterministic recursion limits, mutual-reference semantics and deep recovery.
//! STRESS_OUTPUT additionally emits frames/errors for cross-runtime replay.
use serde_json::{Value, json};
use std::{fs, path::PathBuf};
use wiresqueeze::{Codec, ErrorKind, Options};

fn document(depth: usize, mutual: bool, bad_value: bool) -> String {
    let mut text = String::new();
    for level in 0..depth {
        if mutual {
            text.push_str(if level % 2 == 0 {
                r#"{"kind":"A","value":"#
            } else {
                r#"{"kind":"B","value":"#
            });
        } else {
            text.push_str(r#"{"value":"#);
        }
        text.push_str(if bad_value && level == 31 {
            r#""wrong""#
        } else if level % 2 == 0 {
            "true"
        } else {
            "false"
        });
        text.push_str(r#","next":"#);
    }
    text.push_str("null");
    text.extend(std::iter::repeat_n('}', depth));
    text
}
fn wire_error(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::InvalidJson => "invalid-json",
        ErrorKind::SchemaViolation => "schema-violation",
        ErrorKind::LimitExceeded => "limit-exceeded",
        _ => "unexpected-error-kind",
    }
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn recursive_boundaries_and_deep_recovery() {
    let corpus: Value = serde_json::from_str(include_str!("stress/schemas.json")).unwrap();
    let mut vectors = Vec::new();
    let mut rows = Vec::new();
    let mut context = json!({});
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<(), String> {
        for (id, mutual) in [("recursive-ref", false), ("mutual-ref", true)] {
            let schema = &corpus["positive"].as_array().unwrap().iter().find(|c| c["id"] == id).unwrap()["schema"];
            let validator = jsonschema::options().with_draft(jsonschema::Draft::Draft202012).build(schema).map_err(|e|e.to_string())?;
            for strict in [false, true] {
                let codec = Codec::with_options(&schema.to_string(), Options { strict, ..Options::default() }).map_err(|e|e.to_string())?;
                let mut cases: Vec<(usize, bool, Option<ErrorKind>)> = [1,16,32,48,63].into_iter().map(|d|(d,false,None)).collect();
                if strict {
                    cases.extend([64,96,127].into_iter().map(|d|(d,false,None)));
                    cases.extend([128,256].into_iter().map(|d|(d,false,Some(ErrorKind::InvalidJson))));
                    cases.push((48,true,Some(ErrorKind::SchemaViolation)));
                } else {
                    cases.extend([64,65].into_iter().map(|d|(d,false,Some(ErrorKind::LimitExceeded))));
                    cases.push((48,true,None));
                }
                for (depth, bad_value, expected_error) in cases {
                    let text = document(depth,mutual,bad_value);
                    context = json!({"schema_id":id,"schema":schema,"strict":strict,"depth":depth,"bad_value":bad_value,"json":text});
                    // Only parser-limit rejection cases exceed serde_json's own bound.
                    if depth < 128 {
                        let value: Value = serde_json::from_str(&text).map_err(|e|e.to_string())?;
                        if validator.is_valid(&value) == bad_value { return Err("independent recursive schema validation disagrees with fixture".into()); }
                    }
                    let mut record = context.clone();
                    let summary;
                    if let Some(expected) = expected_error {
                        let error = codec.encode(&text).err().ok_or("over-limit or invalid recursive document was accepted")?;
                        if error.kind != expected { return Err(format!("expected {expected:?}, got {error}")); }
                        record["expected_error"] = json!(wire_error(expected));
                        record["expected_offset"] = json!(error.offset);
                        record["reuse_json"] = json!(document(1,mutual,false));
                        let reuse = document(1,mutual,false);
                        if codec.decode(&codec.encode(&reuse).map_err(|e|e.to_string())?).map_err(|e|e.to_string())? != reuse { return Err("instance was poisoned by rejection".into()); }
                        summary = json!({"schema":id,"strict":strict,"depth":depth,"bad_value":bad_value,"outcome":wire_error(expected)});
                    } else {
                        let encoded = codec.encode_with_stats(&text).map_err(|e|e.to_string())?;
                        let decoded = codec.decode(&encoded.data).map_err(|e|e.to_string())?;
                        if decoded != text { return Err("recursive round trip changed bytes".into()); }
                        if codec.encode(&text).map_err(|e|e.to_string())? != encoded.data { return Err("recursive encoding was not repeatable".into()); }
                        let value: Value = serde_json::from_str(&decoded).map_err(|e|e.to_string())?;
                        if validator.is_valid(&value) == bad_value { return Err("decoded recursive JSON failed independent validation".into()); }
                        if bad_value && (encoded.stats.recovery_events != 1 || encoded.stats.resync_events != 1) { return Err(format!("expected one deep repair, got {:?}",encoded.stats)); }
                        if !bad_value && encoded.stats.recovery_events != 0 { return Err("valid recursive fixture triggered recovery".into()); }
                        record["hex"] = json!(hex(&encoded.data));
                        record["recovery_events"] = json!(encoded.stats.recovery_events);
                        record["resync_events"] = json!(encoded.stats.resync_events);
                        summary = json!({"schema":id,"strict":strict,"depth":depth,"bad_value":bad_value,"outcome":"roundtrip","input_bytes":text.len(),"frame_bytes":encoded.data.len(),"resync_events":encoded.stats.resync_events});
                    }
                    println!("{summary}");
                    vectors.push(record);
                    rows.push(summary);
                }
            }
        }
        Ok(())
    })).unwrap_or_else(|panic| Err(format!("recursion test panicked: {}", panic.downcast_ref::<String>().map(String::as_str).or_else(|| panic.downcast_ref::<&str>().copied()).unwrap_or("non-string panic"))));
    let failure = result.err().map(|error| {
        context["error"] = json!(error);
        context
    });
    if let Ok(output) = std::env::var("STRESS_OUTPUT") {
        let dir = PathBuf::from(output);
        fs::create_dir_all(&dir).unwrap();
        let _ = fs::remove_file(dir.join("recursion-failure.json"));
        fs::write(
            dir.join("recursion.jsonl"),
            vectors.iter().map(|v| format!("{v}\n")).collect::<String>(),
        )
        .unwrap();
        fs::write(dir.join("recursion-report.json"),serde_json::to_vec_pretty(&json!({"status":if failure.is_none(){"passed"}else{"failed"},"cases":rows,"failure":failure})).unwrap()).unwrap();
        if let Some(failure) = &failure {
            fs::write(
                dir.join("recursion-failure.json"),
                serde_json::to_vec_pretty(failure).unwrap(),
            )
            .unwrap();
        }
    }
    assert!(
        failure.is_none(),
        "recursion failure: {}",
        failure.unwrap_or(Value::Null)
    );
}
