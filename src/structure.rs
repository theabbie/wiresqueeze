//! Boundary tracker only; the generic matcher and JSON parser validate syntax.
#[derive(Clone, Copy)]
enum Position {
    Key,
    Colon,
    Value,
    After,
}
#[derive(Clone, Copy)]
enum Lex {
    None,
    String { key: bool, escaped: bool },
    Atom,
}
#[derive(Clone)]
pub(crate) struct Structure {
    stack: Vec<(bool, Position)>,
    root: Position,
    lex: Lex,
}
#[derive(Default)]
pub(crate) struct Events {
    pub start: bool,
    pub end_before: bool,
    pub end_after: bool,
}
impl Structure {
    pub fn new() -> Self {
        Self {
            stack: Vec::new(),
            root: Position::Value,
            lex: Lex::None,
        }
    }
    fn position(&mut self) -> &mut Position {
        self.stack
            .last_mut()
            .map(|frame| &mut frame.1)
            .unwrap_or(&mut self.root)
    }
    pub fn in_string(&self) -> bool {
        matches!(self.lex, Lex::String { .. })
    }
    pub fn feed(&mut self, byte: u8) -> Events {
        let mut events = Events::default();
        match self.lex {
            Lex::String { key, escaped } => {
                self.lex = if escaped {
                    Lex::String {
                        key,
                        escaped: false,
                    }
                } else if byte == b'\\' {
                    Lex::String { key, escaped: true }
                } else if byte == b'"' {
                    *self.position() = if key {
                        Position::Colon
                    } else {
                        Position::After
                    };
                    events.end_after = !key;
                    Lex::None
                } else {
                    self.lex
                };
                return events;
            }
            Lex::Atom => {
                if !is_space(byte) && !matches!(byte, b',' | b']' | b'}') {
                    return events;
                }
                events.end_before = true;
                self.lex = Lex::None;
                *self.position() = Position::After;
            }
            Lex::None => {}
        }
        if is_space(byte) {
            return events;
        }
        match byte {
            b'}' | b']' => {
                self.stack.pop();
                *self.position() = Position::After;
                events.end_after = true;
            }
            b',' => {
                let object = self.stack.last().is_some_and(|frame| frame.0);
                *self.position() = if object {
                    Position::Key
                } else {
                    Position::Value
                };
            }
            b':' => {
                *self.position() = Position::Value;
            }
            _ => {
                let key = matches!(self.position(), Position::Key);
                events.start = !key;
                match byte {
                    b'{' => self.stack.push((true, Position::Key)),
                    b'[' => self.stack.push((false, Position::Value)),
                    b'"' => {
                        self.lex = Lex::String {
                            key,
                            escaped: false,
                        }
                    }
                    _ => self.lex = Lex::Atom,
                }
            }
        }
        events
    }
}
pub(crate) fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n')
}
