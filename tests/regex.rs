use llguidance::{Matcher, ParserFactory, api::TopLevelGrammar};
use serde_json::{Value, json};
use std::{fs, path::PathBuf};
use toktrie::ApproximateTokEnv;
use wiresqueeze::{Codec, Constraint, ErrorKind, Options};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn regex_roundtrips_errors_and_generated_frames() {
    let corpus: Value = serde_json::from_str(include_str!("fixtures/regex.json")).unwrap();
    let mut vectors = Vec::new();
    let mut context = json!({});
    let result = (|| -> Result<(), String> {
        for case in corpus.as_array().unwrap() {
            let pattern = case["pattern"].as_str().unwrap();
            context = json!({"case":case["id"],"pattern":pattern,"phase":"initialization"});
            let validator =
                regex::Regex::new(&format!(r"\A(?:{pattern})\z")).map_err(|e| e.to_string())?;
            let soft = Codec::from_regex(pattern).map_err(|e| e.to_string())?;
            let hard = Codec::from_constraint(
                Constraint::Regex(pattern),
                Options {
                    strict: true,
                    ..Options::default()
                },
            )
            .map_err(|e| e.to_string())?;
            let mut texts: Vec<String> = case["valid"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s.as_str().unwrap().to_owned())
                .collect();
            // Fixed PRNG, fresh matcher each document, every token sampled from its mask.
            let mut factory = ParserFactory::new_simple(&ApproximateTokEnv::single_byte_env())
                .map_err(|e| e.to_string())?;
            factory.quiet();
            let template =
                Matcher::new(factory.create_parser(TopLevelGrammar::from_regex(pattern)));
            if let Some(error) = template.get_error() {
                return Err(error);
            }
            let eos = template
                .tok_env()
                .map_err(|e| e.to_string())?
                .tok_trie()
                .eos_token();
            let mut seed = 0x575351u64;
            for sample in 0..32 {
                context["sample"] = json!(sample);
                let mut matcher = template.clone();
                let mut bytes = Vec::new();
                loop {
                    let mask = matcher.compute_mask_or_eos().map_err(|e| e.to_string())?;
                    let mut choices: Vec<u32> = (0..256).filter(|&b| mask.is_allowed(b)).collect();
                    if mask.is_allowed(eos) {
                        choices.push(eos);
                    }
                    if choices.is_empty() {
                        return Err("regex generated empty mask".into());
                    }
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                    let token = if bytes.len() >= 1024 && mask.is_allowed(eos) {
                        eos
                    } else {
                        choices[(seed >> 32) as usize % choices.len()]
                    };
                    if token == eos {
                        break;
                    }
                    if bytes.len() >= 2048 {
                        return Err("regex generator exceeded byte budget".into());
                    }
                    matcher.consume_token(token).map_err(|e| e.to_string())?;
                    bytes.push(token as u8);
                }
                texts.push(String::from_utf8(bytes).map_err(|e| e.to_string())?);
            }
            for text in texts {
                context = json!({"case":case["id"],"pattern":pattern,"text":text,"phase":"valid-roundtrip"});
                if !validator.is_match(&text) {
                    return Err("regex-generated text failed independent validation".into());
                }
                for (strict, codec) in [(false, &soft), (true, &hard)] {
                    let encoded = codec.encode_with_stats(&text).map_err(|e| e.to_string())?;
                    let decoded = codec.decode(&encoded.data).map_err(|e| e.to_string())?;
                    if decoded != text || !validator.is_match(&decoded) {
                        return Err("regex roundtrip/validation mismatch".into());
                    }
                    if encoded.stats.recovery_events != 0 || encoded.stats.fallback_bytes != 0 {
                        return Err("valid regex text triggered fallback".into());
                    }
                    vectors.push(json!({"case":case["id"],"pattern":pattern,"strict":strict,"text":text,"hex":hex(&encoded.data),"fallback_bytes":0,"recovery_events":0}));
                }
            }
            for invalid in case["invalid"].as_array().unwrap() {
                let text = invalid.as_str().unwrap();
                context = json!({"case":case["id"],"pattern":pattern,"text":text,"phase":"invalid-roundtrip"});
                if validator.is_match(text) {
                    return Err("invalid regex fixture unexpectedly matches".into());
                }
                let error = hard
                    .encode(text)
                    .err()
                    .ok_or("strict regex accepted invalid text")?;
                if error.kind != ErrorKind::ConstraintViolation {
                    return Err(error.to_string());
                }
                vectors.push(json!({"case":case["id"],"pattern":pattern,"strict":true,"text":text,"expected_error":"constraint-violation","expected_offset":error.offset}));
                let encoded = soft.encode_with_stats(text).map_err(|e| e.to_string())?;
                if soft.decode(&encoded.data).map_err(|e| e.to_string())? != text {
                    return Err("regex forgiving mode lost bytes".into());
                }
                if encoded.stats.recovery_events != 1 || encoded.stats.resync_events != 0 {
                    return Err("unexpected regex fallback behavior".into());
                }
                vectors.push(json!({"case":case["id"],"pattern":pattern,"strict":false,"text":text,"hex":hex(&encoded.data),"fallback_bytes":encoded.stats.fallback_bytes,"recovery_events":1}));
            }
            let valid = case["valid"][0].as_str().unwrap();
            if hard
                .decode(&hard.encode(valid).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?
                != valid
            {
                return Err("strict regex instance poisoned".into());
            }
            if soft
                .decode(&soft.encode(valid).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?
                != valid
            {
                return Err("forgiving regex instance poisoned".into());
            }
        }
        Ok(())
    })();
    let failure = result.err().map(|error| {
        context["error"] = json!(error);
        context
    });
    if let Ok(output) = std::env::var("STRESS_OUTPUT") {
        let dir = PathBuf::from(output);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("regex.jsonl"),
            vectors.iter().map(|v| format!("{v}\n")).collect::<String>(),
        )
        .unwrap();
        fs::write(dir.join("regex-report.json"),serde_json::to_vec_pretty(&json!({"status":if failure.is_none(){"passed"}else{"failed"},"patterns":corpus.as_array().unwrap().len(),"cases":vectors.len(),"failure":failure})).unwrap()).unwrap();
        let _ = fs::remove_file(dir.join("regex-failure.json"));
        if let Some(failure) = &failure {
            fs::write(
                dir.join("regex-failure.json"),
                serde_json::to_vec_pretty(failure).unwrap(),
            )
            .unwrap();
        }
    }
    assert!(
        failure.is_none(),
        "regex failure: {}",
        failure.unwrap_or(Value::Null)
    );
}

#[test]
fn invalid_regex_and_size_limits() {
    for pattern in ["[", "(", "(?=a)a", r"(a)\1"] {
        assert_eq!(
            Codec::from_regex(pattern).err().unwrap().kind,
            ErrorKind::InvalidRegex,
            "{pattern}"
        );
    }
    let small = Codec::from_constraint(
        Constraint::Regex(".*"),
        Options {
            max_bytes: 2,
            ..Options::default()
        },
    )
    .unwrap();
    assert_eq!(
        small.encode("abc").unwrap_err().kind,
        ErrorKind::LimitExceeded
    );
    let typed_json =
        Codec::from_constraint(Constraint::JsonSchema("{}"), Options::default()).unwrap();
    assert_eq!(
        typed_json.encode("null").unwrap(),
        Codec::new("{}").unwrap().encode("null").unwrap()
    );
}

#[test]
fn compact_frames_use_out_of_band_configuration() {
    let strict = Options {
        strict: true,
        ..Options::default()
    };
    let a = Codec::from_constraint(Constraint::Regex("a"), strict).unwrap();
    let b = Codec::from_constraint(Constraint::Regex("b"), strict).unwrap();
    // No constraint identifier: identical probability paths have identical frames.
    let frame = a.encode("a").unwrap();
    assert_eq!(frame, vec![2, 1, 0x40, 0, 0, 0, 0]);
    assert_eq!(frame, b.encode("b").unwrap());
    assert_eq!(a.decode(&frame).unwrap(), "a");
    assert_eq!(b.decode(&frame).unwrap(), "b");

    let codec = Codec::from_regex("a*").unwrap();
    for (size, header) in [(0, vec![2, 0]), (127, vec![2, 127]), (128, vec![2, 128, 1])] {
        let text = "a".repeat(size);
        let data = codec.encode(&text).unwrap();
        assert!(data.starts_with(&header));
        assert_eq!(codec.decode(&data).unwrap(), text);
    }
}
