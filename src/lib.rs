//! Schema- or regex-conditioned, lossless text compression for Rust and WebAssembly.
//!
//! ```
//! use wiresqueeze::Codec;
//! let codec = Codec::new(r#"{"type":"object"}"#)?;
//! let input = r#"{"message":"hello"}"#;
//! let compressed = codec.encode(input)?;
//! assert_eq!(codec.decode(&compressed)?, input);
//! # Ok::<(), wiresqueeze::Error>(())
//! ```
mod arithmetic;
#[cfg(target_arch = "wasm32")]
mod component;
mod frame;
mod model;
mod structure;

use model::{Cursor, Model};

/// Stable error categories across the Rust and WIT APIs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    InvalidSchema,
    InvalidRegex,
    InvalidJson,
    SchemaViolation,
    ConstraintViolation,
    CorruptData,
    LimitExceeded,
    Model,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub kind: ErrorKind,
    pub message: String,
    /// UTF-8 byte offset, when associated with an input byte.
    pub offset: Option<u64>,
}
impl Error {
    fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            offset: None,
        }
    }
    fn at(kind: ErrorKind, message: impl Into<String>, offset: usize) -> Self {
        Self {
            kind,
            message: message.into(),
            offset: Some(offset as u64),
        }
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.message)?;
        if let Some(offset) = self.offset {
            write!(f, " (byte {offset})")?;
        }
        Ok(())
    }
}
impl std::error::Error for Error {}
pub type Result<T> = std::result::Result<T, Error>;

/// Explicit constraint selection; regex strings are never guessed from JSON.
#[derive(Debug, Clone, Copy)]
pub enum Constraint<'a> {
    JsonSchema(&'a str),
    Regex(&'a str),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConstraintKind {
    JsonSchema,
    Regex,
}

/// Per-instance settings. Strict mode is off by default.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub strict: bool,
    /// Maximum uncompressed UTF-8 bytes accepted by encode or decode.
    pub max_bytes: u32,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            strict: false,
            max_bytes: 16 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    pub constraint_bytes: u64,
    pub fallback_bytes: u64,
    pub recovery_events: u64,
    pub resync_events: u64,
}
#[derive(Debug)]
pub struct Encoded {
    pub data: Vec<u8>,
    pub stats: Stats,
}

/// Reusable constraint-initialized codec. Each call starts a fresh input state.
///
/// Preserves exact UTF-8 text, including spacing and escape spellings.
/// Regex constraints accept raw text; forgiving regex falls back to uniform bytes
/// after its first mismatch. JSON Schema constraints require valid JSON.
/// For JSON, forgiving mode accepts schema deviations, not malformed JSON. Strict mode
/// enforces the llguidance-compiled grammar, whose supported schema subset and
/// serialization constraints are not a general-purpose JSON Schema validator.
pub struct Codec {
    schema: Cursor,
    generic: Option<Cursor>,
    options: Options,
    kind: ConstraintKind,
}

impl Codec {
    pub fn new(schema: &str) -> Result<Self> {
        Self::with_options(schema, Options::default())
    }
    /// JSON Schema convenience constructor; equivalent to `from_constraint`.
    pub fn with_options(schema: &str, options: Options) -> Result<Self> {
        Self::from_constraint(Constraint::JsonSchema(schema), options)
    }
    /// Compile a regex over raw UTF-8 text with forgiving defaults.
    pub fn from_regex(pattern: &str) -> Result<Self> {
        Self::from_constraint(Constraint::Regex(pattern), Options::default())
    }
    pub fn from_constraint(rule: Constraint<'_>, options: Options) -> Result<Self> {
        if options.max_bytes == 0 {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                "max_bytes must be positive",
            ));
        }
        let source = match rule {
            Constraint::JsonSchema(s) | Constraint::Regex(s) => s,
        };
        if source.len() > 1024 * 1024 {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                "constraint exceeds 1 MiB",
            ));
        }
        let (schema, generic, kind) = match rule {
            Constraint::JsonSchema(source) => {
                let value: serde_json::Value = serde_json::from_str(source)
                    .map_err(|e| Error::new(ErrorKind::InvalidSchema, e.to_string()))?;
                if !value.is_object() && !value.is_boolean() {
                    return Err(Error::new(
                        ErrorKind::InvalidSchema,
                        "schema must be an object or boolean",
                    ));
                }
                let cursor = Cursor::compile(value)?;
                let generic = if options.strict {
                    None
                } else {
                    Some(Cursor::compile(serde_json::json!({}))?)
                };
                (cursor, generic, ConstraintKind::JsonSchema)
            }
            Constraint::Regex(pattern) => {
                (Cursor::compile_regex(pattern)?, None, ConstraintKind::Regex)
            }
        };
        Ok(Self {
            schema,
            generic,
            options,
            kind,
        })
    }
    fn model(&self) -> Model {
        Model::new(
            self.schema.clone(),
            self.generic.clone(),
            self.options.strict,
            self.kind,
        )
    }
    fn validate_input(&self, input: &str) -> Result<()> {
        if self.kind == ConstraintKind::JsonSchema {
            Self::validate_json(input)?;
        }
        Ok(())
    }
    fn validate_json(input: &str) -> Result<()> {
        serde_json::from_str::<serde_json::Value>(input)
            .map_err(|e| Error::new(ErrorKind::InvalidJson, e.to_string()))?;
        Ok(())
    }
    fn check_size(&self, size: usize) -> Result<()> {
        if size > self.options.max_bytes as usize {
            Err(Error::new(
                ErrorKind::LimitExceeded,
                "document exceeds max_bytes",
            ))
        } else {
            Ok(())
        }
    }
    pub fn encode(&self, json: &str) -> Result<Vec<u8>> {
        Ok(self.encode_with_stats(json)?.data)
    }
    pub fn encode_with_stats(&self, json: &str) -> Result<Encoded> {
        self.check_size(json.len())?;
        self.validate_input(json)?;
        let mut model = self.model();
        let mut encoder = arithmetic::Encoder::new();
        for (offset, byte) in json.bytes().enumerate() {
            let distribution = model.distribution()?;
            encoder.write(byte, &distribution).map_err(|mut error| {
                error.offset = Some(offset as u64);
                if self.kind == ConstraintKind::Regex && error.kind == ErrorKind::SchemaViolation {
                    error.kind = ErrorKind::ConstraintViolation;
                }
                error
            })?;
            model.advance(byte, offset)?;
        }
        model.finish()?;
        let data = frame::encode(json.len() as u32, &encoder.finish());
        Ok(Encoded {
            data,
            stats: model.stats,
        })
    }
    /// Decode using the same constraint and mode as the encoder.
    /// The frame does not identify the constraint or verify integrity. Incorrect
    /// configuration or damaged input may produce incorrect text without an error.
    pub fn decode(&self, data: &[u8]) -> Result<String> {
        let (size, payload) = frame::decode(data)?;
        let size = size as usize;
        self.check_size(size)?;
        // Each byte needs at most 15 model bits, plus arithmetic termination.
        if payload.len() > size.saturating_mul(2).saturating_add(16) {
            return Err(Error::new(
                ErrorKind::CorruptData,
                "oversized arithmetic payload",
            ));
        }
        let mut decoder = arithmetic::Decoder::new(payload)?;
        let mut model = self.model();
        let mut output = Vec::new();
        output
            .try_reserve(size)
            .map_err(|_| Error::new(ErrorKind::LimitExceeded, "cannot allocate output"))?;
        for offset in 0..size {
            let byte = decoder.read(&model.distribution()?)?;
            model.advance(byte, offset)?;
            output.push(byte);
        }
        model.finish()?;
        let json = String::from_utf8(output)
            .map_err(|_| Error::new(ErrorKind::CorruptData, "decoded data is not UTF-8"))?;
        self.validate_input(&json)?;
        Ok(json)
    }
}
