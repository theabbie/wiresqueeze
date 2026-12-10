use std::collections::VecDeque;

use llguidance::{Matcher, ParserFactory, api::TopLevelGrammar};
use serde_json::Value;
use toktrie::ApproximateTokEnv;

use crate::{
    ConstraintKind, Error, ErrorKind, Result, Stats,
    arithmetic::Distribution,
    structure::{Structure, is_space},
};

const MAX_DEPTH: usize = 64;
const REPAIR_NODES: usize = 512;
const REPAIR_BYTES: usize = 256;
const REPAIR_ATTEMPTS: usize = 16;

#[derive(Clone)]
pub(crate) struct Cursor {
    matcher: Matcher,
    terminal: bool,
    started: bool,
    json: bool,
}
impl Cursor {
    pub fn compile(mut schema: Value) -> Result<Self> {
        if schema == Value::Bool(true) {
            schema = serde_json::json!({});
        }
        if let Some(object) = schema.as_object_mut() {
            if object.contains_key("x-guidance") {
                return Err(Error::new(
                    ErrorKind::InvalidSchema,
                    "x-guidance options are reserved by the codec",
                ));
            }
            object.insert(
                "x-guidance".into(),
                serde_json::json!({
                    "json_allow_general_unicode_escapes": true,
                    "whitespace_flexible": true,
                    "lenient": false,
                    "coerce_one_of": false
                }),
            );
        }
        Self::from_grammar(TopLevelGrammar::from_json_schema(schema), true)
    }
    pub fn compile_regex(pattern: &str) -> Result<Self> {
        Self::from_grammar(TopLevelGrammar::from_regex(pattern), false)
    }
    fn from_grammar(grammar: TopLevelGrammar, json: bool) -> Result<Self> {
        let kind = if json {
            ErrorKind::InvalidSchema
        } else {
            ErrorKind::InvalidRegex
        };
        let env = ApproximateTokEnv::single_byte_env();
        let mut factory = ParserFactory::new_simple(&env).map_err(model_error)?;
        factory.quiet();
        let mut matcher = Matcher::new(factory.create_parser(grammar));
        if let Some(message) = matcher.get_error() {
            return Err(Error::new(kind, message));
        }
        let warnings = matcher.grammar_warnings();
        if !warnings.is_empty() {
            return Err(Error::new(kind, warnings.join("; ")));
        }
        Ok(Self {
            matcher,
            terminal: false,
            started: false,
            json,
        })
    }
    pub fn accepting(&mut self) -> Result<bool> {
        if self.terminal {
            Ok(true)
        } else {
            self.matcher.is_accepting().map_err(model_error)
        }
    }
    pub fn mask(&mut self) -> Result<[bool; 256]> {
        let mut allowed = [false; 256];
        if !self.terminal {
            let mask = self.matcher.compute_mask_or_eos().map_err(model_error)?;
            for (byte, bit) in allowed.iter_mut().enumerate() {
                *bit = mask.is_allowed(byte as u32);
            }
        }
        if self.json && (!self.started || self.accepting()?) {
            for byte in [b' ', b'\t', b'\r', b'\n'] {
                allowed[usize::from(byte)] = true;
            }
        }
        Ok(allowed)
    }
    pub fn advance(&mut self, byte: u8) -> Result<bool> {
        if self.json && !self.started && is_space(byte) {
            return Ok(true);
        }
        self.started = true;
        if !self.terminal {
            let mask = self.matcher.compute_mask_or_eos().map_err(model_error)?;
            if mask.is_allowed(u32::from(byte)) {
                self.matcher
                    .consume_token(u32::from(byte))
                    .map_err(model_error)?;
                return Ok(true);
            }
        }
        if self.json && is_space(byte) && self.accepting()? {
            self.terminal = true;
            return Ok(true);
        }
        Ok(false)
    }
}

fn model_error(error: impl std::fmt::Display) -> Error {
    Error::new(ErrorKind::Model, error.to_string())
}

struct Recovery {
    start: Cursor,
    depth: usize,
    complete: bool,
    suffix: Vec<u8>,
}

pub(crate) struct Model {
    schema: Option<Cursor>,
    generic: Option<Cursor>,
    strict: bool,
    kind: ConstraintKind,
    structure: Structure,
    checkpoints: Vec<Option<Cursor>>,
    recovery: Option<Recovery>,
    attempts: usize,
    pub stats: Stats,
}

impl Model {
    pub fn new(
        schema: Cursor,
        generic: Option<Cursor>,
        strict: bool,
        kind: ConstraintKind,
    ) -> Self {
        Self {
            schema: Some(schema),
            generic,
            strict,
            kind,
            structure: Structure::new(),
            checkpoints: Vec::new(),
            recovery: None,
            attempts: 0,
            stats: Stats::default(),
        }
    }
    pub fn distribution(&mut self) -> Result<Distribution> {
        let cursor = if let Some(schema) = &mut self.schema {
            self.stats.constraint_bytes += 1;
            schema
        } else {
            self.stats.fallback_bytes += 1;
            if self.kind == ConstraintKind::Regex {
                return Ok(Distribution::new(&[true; 256], false));
            }
            self.generic
                .as_mut()
                .ok_or_else(|| model_error("missing generic matcher"))?
        };
        Ok(Distribution::new(&cursor.mask()?, self.strict))
    }
    pub fn advance(&mut self, byte: u8, offset: usize) -> Result<()> {
        if self.kind == ConstraintKind::Regex {
            if let Some(cursor) = &mut self.schema
                && !cursor.advance(byte)?
            {
                if self.strict {
                    return Err(Error::at(
                        ErrorKind::ConstraintViolation,
                        "input violates regex",
                        offset,
                    ));
                }
                // No JSON boundaries exist in arbitrary text. Stop guidance after
                // the first mismatch and use uniform bytes for this document.
                self.schema = None;
                self.stats.recovery_events += 1;
            }
            return Ok(());
        }
        if self.strict {
            if !self
                .schema
                .as_mut()
                .expect("strict schema cursor")
                .advance(byte)?
            {
                return Err(Error::at(
                    ErrorKind::SchemaViolation,
                    "input violates the compiled schema",
                    offset,
                ));
            }
            return Ok(());
        }
        if !self
            .generic
            .as_mut()
            .expect("forgiving generic cursor")
            .advance(byte)?
        {
            return Err(Error::at(
                ErrorKind::InvalidJson,
                "input is outside the generic JSON grammar",
                offset,
            ));
        }
        let events = self.structure.feed(byte);
        if events.start {
            if self.checkpoints.len() >= MAX_DEPTH {
                return Err(Error::at(
                    ErrorKind::LimitExceeded,
                    "JSON nesting exceeds 64 values",
                    offset,
                ));
            }
            self.checkpoints.push(self.schema.clone());
        }
        if let Some(schema) = &mut self.schema
            && !schema.advance(byte)?
        {
            self.stats.recovery_events += 1;
            self.schema = None;
            self.promote(self.checkpoints.len());
        }

        let before_depth = self.checkpoints.len();
        if let Some(recovery) = &mut self.recovery {
            if events.end_before && recovery.depth == before_depth {
                recovery.complete = true;
            }
            if recovery.complete {
                recovery.suffix.push(byte);
            }
        }
        // The delimiter itself is encoded using the generic model. Only after
        // consuming it do both sides try the same bounded shadow-state repair.
        let try_repair = self
            .recovery
            .as_ref()
            .is_some_and(|r| r.complete && matches!(byte, b',' | b']' | b'}'));
        if try_repair {
            let recovery = self.recovery.take().expect("recovery exists");
            if self.attempts < REPAIR_ATTEMPTS {
                self.attempts += 1;
                // Failure in a speculative shadow branch is a failed repair, not
                // a failure of the real generic JSON stream.
                if let Ok(Some(cursor)) = repair(&recovery.start, &recovery.suffix) {
                    self.schema = Some(cursor);
                    self.stats.resync_events += 1;
                } else {
                    self.promote(recovery.depth.saturating_sub(1));
                }
            }
        } else if self
            .recovery
            .as_ref()
            .is_some_and(|r| r.suffix.len() > REPAIR_BYTES)
        {
            let depth = self.recovery.take().expect("recovery exists").depth;
            self.promote(depth.saturating_sub(1));
        }
        if events.end_before {
            self.checkpoints.pop();
        }
        if events.end_after {
            if let Some(recovery) = &mut self.recovery
                && recovery.depth == self.checkpoints.len()
            {
                recovery.complete = true;
            }
            self.checkpoints.pop();
        }
        Ok(())
    }
    fn promote(&mut self, max_depth: usize) {
        self.recovery = self
            .checkpoints
            .iter()
            .take(max_depth)
            .enumerate()
            .rev()
            .find_map(|(index, cursor)| {
                cursor.clone().map(|start| Recovery {
                    start,
                    depth: index + 1,
                    complete: false,
                    suffix: Vec::new(),
                })
            });
    }
    pub fn finish(&mut self) -> Result<()> {
        if self.kind == ConstraintKind::Regex {
            if let Some(cursor) = &mut self.schema
                && !cursor.accepting()?
            {
                if self.strict {
                    return Err(Error::new(
                        ErrorKind::ConstraintViolation,
                        "text ends before the regex accepts",
                    ));
                }
                self.schema = None;
                self.stats.recovery_events += 1;
            }
            return Ok(());
        }
        let cursor = if self.strict {
            self.schema.as_mut().expect("strict schema cursor")
        } else {
            self.generic.as_mut().expect("generic cursor")
        };
        if !cursor.accepting()? {
            return Err(Error::new(
                if self.strict {
                    ErrorKind::SchemaViolation
                } else {
                    ErrorKind::InvalidJson
                },
                "document is not complete under the compiled grammar",
            ));
        }
        Ok(())
    }
}

/// Find a small valid shadow value, followed by the actual observed delimiter.
/// Search ordering and limits are format constants, never time-based.
fn repair(start: &Cursor, suffix: &[u8]) -> Result<Option<Cursor>> {
    let mut queue = VecDeque::from([(start.clone(), Vec::<u8>::new(), Structure::new())]);
    for _ in 0..REPAIR_NODES {
        let Some((mut cursor, bytes, structure)) = queue.pop_front() else {
            break;
        };
        if let Ok(value) = serde_json::from_slice::<Value>(&bytes) {
            let mut candidate = cursor.clone();
            let mut viable = true;
            for &byte in suffix {
                if !candidate.advance(byte)? {
                    viable = false;
                    break;
                }
            }
            if viable {
                return Ok(Some(candidate));
            }
            if !value.is_number() {
                continue;
            }
        }
        if bytes.len() >= REPAIR_BYTES {
            continue;
        }
        let mask = cursor.mask()?;
        // Close strings/containers early; choose compact canonical values first.
        let priority = b"\"}]0ntf1-23456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
        let mut choices: Vec<u8> = priority.iter().copied().chain(0..=255u8).collect();
        let mut seen = [false; 256];
        choices.retain(|&byte| {
            let i = usize::from(byte);
            if seen[i] {
                return false;
            }
            seen[i] = true;
            mask[i] && (structure.in_string() || !is_space(byte))
        });
        for byte in choices.into_iter().take(8) {
            if queue.len() >= 64 {
                break;
            }
            let mut next = cursor.clone();
            if next.advance(byte)? {
                let mut next_bytes = bytes.clone();
                next_bytes.push(byte);
                let mut next_structure = structure.clone();
                next_structure.feed(byte);
                queue.push_back((next, next_bytes, next_structure));
            }
        }
    }
    Ok(None)
}
