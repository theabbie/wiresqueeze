use wiresqueeze::{Codec, Options};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let schema = r#"{"type":"object","properties":{"color":{"enum":["red","green","blue"]},"count":{"type":"integer"}},"required":["color","count"],"additionalProperties":false}"#;
    let codec = Codec::new(schema)?;
    if std::env::args().any(|arg| arg == "--fixture") {
        let json = r#"{"color":"purple","count":123456}"#;
        let hex: String = codec
            .encode(json)?
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(
                &serde_json::json!({"schema": schema, "json": json, "hex": hex})
            )?
        );
        return Ok(());
    }
    for json in [
        r#"{"color":"red","count":42}"#,
        r#"{"color":"purple","count":123456}"#,
    ] {
        let result = codec.encode_with_stats(json)?;
        assert_eq!(codec.decode(&result.data)?, json);
        println!(
            "{json}\n{} input bytes -> {} frame bytes (compact framing); {:?}\n",
            json.len(),
            result.data.len(),
            result.stats
        );
    }
    let item_schema: serde_json::Value = serde_json::from_str(schema)?;
    let batch_codec =
        Codec::new(&serde_json::json!({"type":"array", "items": item_schema}).to_string())?;
    let batch = serde_json::to_string(
        &(0..200)
            .map(|i| serde_json::json!({"color":"red", "count":i}))
            .collect::<Vec<_>>(),
    )?;
    let compressed = batch_codec.encode(&batch)?;
    assert_eq!(batch_codec.decode(&compressed)?, batch);
    println!(
        "Batch: {} input bytes -> {} frame bytes",
        batch.len(),
        compressed.len()
    );
    let strict = Codec::with_options(
        schema,
        Options {
            strict: true,
            ..Options::default()
        },
    )?;
    println!(
        "Strict: {}",
        strict
            .encode(r#"{"color":"purple","count":1}"#)
            .unwrap_err()
    );
    Ok(())
}
