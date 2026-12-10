wit_bindgen::generate!({ path: "wit", world: "wiresqueeze" });

use exports::wiresqueeze::library::compression::{
    self, Codec, CodecError, ErrorKind, Guest, GuestCodec,
};

struct Wiresqueeze;
impl Guest for Wiresqueeze {
    type Codec = crate::Codec;
    fn create_constrained_codec(
        rule: compression::Constraint,
        settings: Option<compression::Options>,
    ) -> Result<Codec, CodecError> {
        let options = settings
            .map(|s| crate::Options {
                strict: s.strict,
                max_bytes: s.max_bytes,
            })
            .unwrap_or_default();
        let rule = match &rule {
            compression::Constraint::JsonSchema(source) => crate::Constraint::JsonSchema(source),
            compression::Constraint::Regex(pattern) => crate::Constraint::Regex(pattern),
        };
        crate::Codec::from_constraint(rule, options)
            .map(Codec::new)
            .map_err(Into::into)
    }
    fn create_codec(
        schema: String,
        settings: Option<compression::Options>,
    ) -> Result<Codec, CodecError> {
        let options = settings
            .map(|s| crate::Options {
                strict: s.strict,
                max_bytes: s.max_bytes,
            })
            .unwrap_or_default();
        crate::Codec::with_options(&schema, options)
            .map(Codec::new)
            .map_err(Into::into)
    }
}
impl GuestCodec for crate::Codec {
    fn encode(&self, json: String) -> Result<Vec<u8>, CodecError> {
        self.encode(&json).map_err(Into::into)
    }
    fn decode(&self, data: Vec<u8>) -> Result<String, CodecError> {
        self.decode(&data).map_err(Into::into)
    }
    fn encode_with_stats(&self, json: String) -> Result<compression::Encoded, CodecError> {
        self.encode_with_stats(&json)
            .map(|result| compression::Encoded {
                data: result.data,
                stats: compression::Stats {
                    constraint_bytes: result.stats.constraint_bytes,
                    fallback_bytes: result.stats.fallback_bytes,
                    recovery_events: result.stats.recovery_events,
                    resync_events: result.stats.resync_events,
                },
            })
            .map_err(Into::into)
    }
}
impl From<crate::Error> for CodecError {
    fn from(error: crate::Error) -> Self {
        let kind = match error.kind {
            crate::ErrorKind::InvalidSchema => ErrorKind::InvalidSchema,
            crate::ErrorKind::InvalidRegex => ErrorKind::InvalidRegex,
            crate::ErrorKind::ConstraintViolation => ErrorKind::ConstraintViolation,
            crate::ErrorKind::InvalidJson => ErrorKind::InvalidJson,
            crate::ErrorKind::SchemaViolation => ErrorKind::SchemaViolation,
            crate::ErrorKind::CorruptData => ErrorKind::CorruptData,
            crate::ErrorKind::LimitExceeded => ErrorKind::LimitExceeded,
            crate::ErrorKind::Model => ErrorKind::Model,
        };
        Self {
            kind,
            message: error.message,
            offset: error.offset,
        }
    }
}
export!(Wiresqueeze);
