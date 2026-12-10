use wiresqueeze::{Codec, ErrorKind, Options};

const SCHEMA: &str = r#"{"type":"object","properties":{"color":{"enum":["red","green","blue"]},"count":{"type":"integer"}},"required":["color","count"],"additionalProperties":false}"#;

#[test]
fn valid_roundtrip_and_reuse() {
    for strict in [false, true] {
        let codec = Codec::with_options(
            SCHEMA,
            Options {
                strict,
                ..Options::default()
            },
        )
        .unwrap();
        for json in [
            r#"{"color":"red","count":42}"#,
            " \n{\"color\": \"green\", \"count\": -12}\r\n",
        ] {
            let encoded = codec.encode_with_stats(json).unwrap();
            assert_eq!(codec.decode(&encoded.data).unwrap(), json);
            assert_eq!(encoded.data, codec.encode(json).unwrap());
            assert_eq!(encoded.stats.recovery_events, 0);
        }
    }
}

#[test]
fn wrong_enum_repairs_before_next_field() {
    let codec = Codec::new(SCHEMA).unwrap();
    let json = r#"{"color":"purple","count":123456}"#;
    let result = codec.encode_with_stats(json).unwrap();
    assert_eq!(codec.decode(&result.data).unwrap(), json);
    assert_eq!(result.stats.recovery_events, 1);
    assert_eq!(result.stats.resync_events, 1);
    assert!(result.stats.constraint_bytes > result.stats.fallback_bytes);
    let strict = Codec::with_options(
        SCHEMA,
        Options {
            strict: true,
            ..Options::default()
        },
    )
    .unwrap();
    let error = strict.encode(json).unwrap_err();
    assert_eq!(error.kind, ErrorKind::SchemaViolation);
    assert_eq!(error.offset, Some(10));
}

#[test]
fn forgiving_nested_arrays_and_structural_violations() {
    let schema = r#"{"type":"array","items":{"type":"object","properties":{"color":{"enum":["red"]},"count":{"type":"integer"}},"required":["color","count"],"additionalProperties":false}}"#;
    let codec = Codec::new(schema).unwrap();
    for json in [
        r#"[{"color":123,"count":4},{"color":"red","count":5}]"#,
        r#"[{"color":{"nested":[1,true,null]},"count":4},{"color":"red","count":5}]"#,
        r#"[{"extra":true,"color":"red","count":4},{"color":"red","count":5}]"#,
        r#"[{"color":"red"},{"color":"red","count":5}]"#,
        r#"[{"color":"red","count":4,"extra":"oops"},{"color":"red","count":5}]"#,
        r#"[{},[],false,{"color":"red","count":5}]"#,
    ] {
        let result = codec.encode_with_stats(json).unwrap();
        assert_eq!(codec.decode(&result.data).unwrap(), json);
        assert!(result.stats.recovery_events > 0);
    }
}

#[test]
fn generic_json_preserves_bytes() {
    for strict in [false, true] {
        let codec = Codec::with_options(
            "{}",
            Options {
                strict,
                ..Options::default()
            },
        )
        .unwrap();
        for json in [
            "null",
            "true",
            "false",
            "0",
            "-0.0",
            "1.234e-10",
            "6887978837.1e550419355026361086620088097",
            "12345678901234567890123456789012345678901234567890",
            "123 \n",
            r#""Hello 世界 🦀""#,
            r#""\u4e16\u754c\n\"\\""#,
            r#"[1,2,3,true,false,null,"a",{},[]]"#,
            "\n{\"b\": [1, 2], \"a\": {\"x\": \"\\t\"}}  \n",
        ] {
            let data = codec
                .encode(json)
                .unwrap_or_else(|e| panic!("{json:?}: {e}"));
            assert_eq!(codec.decode(&data).unwrap(), json);
        }
    }
}

#[test]
fn rejects_invalid_input_and_malformed_frames() {
    let codec = Codec::new(SCHEMA).unwrap();
    for json in ["{", "", "NaN", "{} trailing", "[1,]", "true false"] {
        assert_eq!(codec.encode(json).unwrap_err().kind, ErrorKind::InvalidJson);
    }
    let data = codec.encode(r#"{"color":"red","count":42}"#).unwrap();
    for bad in [
        vec![],
        vec![2],
        vec![2, 0x80],
        vec![2, 0x80, 0, 0, 0, 0, 0],
        vec![2, 0xff, 0xff, 0xff, 0xff, 0x10, 0, 0, 0, 0],
        b"WSQ1".to_vec(),
        data[..data.len() / 2].to_vec(),
    ] {
        assert_eq!(codec.decode(&bad).unwrap_err().kind, ErrorKind::CorruptData);
    }
    let mut oversized = data.clone();
    oversized.resize(1000, 0);
    assert_eq!(
        codec.decode(&oversized).unwrap_err().kind,
        ErrorKind::CorruptData
    );
    // A declared length above the local cap is rejected before allocating output.
    assert_eq!(
        codec
            .decode(&[2, 0xff, 0xff, 0xff, 0xff, 0x0f, 0, 0, 0, 0])
            .unwrap_err()
            .kind,
        ErrorKind::LimitExceeded
    );
    let small = Codec::with_options(
        SCHEMA,
        Options {
            max_bytes: 2,
            ..Options::default()
        },
    )
    .unwrap();
    assert_eq!(
        small.decode(&data).unwrap_err().kind,
        ErrorKind::LimitExceeded
    );
    assert_eq!(
        small.encode("null").unwrap_err().kind,
        ErrorKind::LimitExceeded
    );
}

#[test]
fn initialized_instances_are_independent() {
    let a = Codec::new(r#"{"const":"a"}"#).unwrap();
    let b = Codec::new(r#"{"const":"b"}"#).unwrap();
    let encoded = a.encode(r#""a""#).unwrap();
    let other = b.encode(r#""b""#).unwrap();
    assert_eq!(b.decode(&other).unwrap(), r#""b""#);
    assert!(a.encode("broken").is_err());
    assert_eq!(a.decode(&encoded).unwrap(), r#""a""#);
    assert!(Codec::new("bad schema").is_err());
    assert!(Codec::new(r#"{"type":"invalid"}"#).is_err());
}

#[test]
fn native_matches_portable_fixture() {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/cross-platform.json")).unwrap();
    let schema = fixture["schema"].as_str().unwrap();
    let json = fixture["json"].as_str().unwrap();
    let hex = fixture["hex"].as_str().unwrap();
    let data: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect();
    let codec = Codec::new(schema).unwrap();
    assert_eq!(codec.decode(&data).unwrap(), json);
    assert_eq!(codec.encode(json).unwrap(), data);
}

#[test]
fn generated_documents_and_bounded_fallback() {
    let schema = r#"{"type":"array","items":{"type":"object","properties":{"color":{"enum":["red"]},"count":{"type":"integer"}},"required":["color","count"],"additionalProperties":false}}"#;
    let codec = Codec::new(schema).unwrap();
    let values = [
        serde_json::json!("red"),
        serde_json::json!("purple"),
        serde_json::json!("\\\"},:世界"),
        serde_json::json!(42),
        serde_json::json!(null),
        serde_json::json!([false, {"x": "y"}]),
    ];
    for i in 0..36 {
        let records: Vec<_> = (0..3).map(|j| serde_json::json!({"color": values[(i + j) % values.len()], "count": i * 100 + j})).collect();
        let text = if i % 2 == 0 {
            serde_json::to_string(&records)
        } else {
            serde_json::to_string_pretty(&records)
        }
        .unwrap();
        let result = codec.encode_with_stats(&text).unwrap();
        assert_eq!(codec.decode(&result.data).unwrap(), text);
        assert_eq!(
            result.stats.constraint_bytes + result.stats.fallback_bytes,
            text.len() as u64
        );
    }
    // Exhaust the fixed per-document repair budget; subsequent bytes stay generic.
    let records = vec![serde_json::json!({"color": "purple", "count": 1}); 24];
    let text = serde_json::to_string(&records).unwrap();
    let result = codec.encode_with_stats(&text).unwrap();
    assert_eq!(codec.decode(&result.data).unwrap(), text);
    assert_eq!(result.stats.resync_events, 16);
    // A very long required literal cannot be synthesized within repair's byte cap.
    let schema = serde_json::json!({"type":"array", "items":{"const":"a".repeat(400)}}).to_string();
    let codec = Codec::new(&schema).unwrap();
    let text = r#"["bad","also bad"]"#;
    let result = codec.encode_with_stats(text).unwrap();
    assert_eq!(codec.decode(&result.data).unwrap(), text);
    assert_eq!(result.stats.resync_events, 0);
}

#[test]
fn number_boundary_recovery_and_root_deviation() {
    let codec =
        Codec::new(r#"{"type":"array","items":{"type":"integer","minimum":10,"maximum":20}}"#)
            .unwrap();
    for text in [
        "[1,15]",
        "[100,16]",
        "[12.5,17]",
        "[null,18]",
        "[\"oops\",19]",
    ] {
        let result = codec.encode_with_stats(text).unwrap();
        assert_eq!(codec.decode(&result.data).unwrap(), text);
        assert!(
            result.stats.resync_events >= 1,
            "{text}: {:?}",
            result.stats
        );
    }
    let codec = Codec::new(r#"{"type":"object"}"#).unwrap();
    for text in ["null", "[1,true]", "\"not an object\""] {
        assert_eq!(codec.decode(&codec.encode(text).unwrap()).unwrap(), text);
    }
}

#[test]
fn reference_schema_and_strict_eof() {
    let schema = r##"{"type":"array","items":{"$ref":"#/$defs/item"},"$defs":{"item":{"enum":["yes","no"]}}}"##;
    let codec = Codec::new(schema).unwrap();
    let json = r#"["maybe","yes","no"]"#;
    let result = codec.encode_with_stats(json).unwrap();
    assert_eq!(codec.decode(&result.data).unwrap(), json);
    assert_eq!(result.stats.resync_events, 1);
    let strict = Codec::with_options(
        r#"{"type":"integer","minimum":100}"#,
        Options {
            strict: true,
            ..Options::default()
        },
    )
    .unwrap();
    assert_eq!(
        strict.encode("1").unwrap_err().kind,
        ErrorKind::SchemaViolation
    );
    assert!(strict.encode("100").is_ok());
}
