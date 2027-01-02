// SPDX-License-Identifier: Apache-2.0
//! The directions of pins from a cell library in the Liberty format.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use verilox_elab::Direction;

use super::edit::{check_name, EditError};
use super::{Gate, Netlist};

/// The directions of pins, by the names of cells and pins.
pub(super) type Directions = HashMap<Arc<str>, HashMap<Arc<str>, Direction>>;

/// Why a cell library was not read. The netlist is as it was before.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum LibertyError {
    /// The text is no library.
    #[non_exhaustive]
    Syntax {
        /// Line, from 1.
        line: usize,
        /// What is wrong there.
        message: String,
    },
    /// An instance connects a pin as its direction does not allow.
    #[non_exhaustive]
    Pin {
        /// Name of the cell.
        cell: String,
        /// Name of the pin.
        pin: String,
        /// Why it is refused.
        error: EditError,
    },
}

impl fmt::Display for LibertyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LibertyError::Syntax { line, message } => write!(f, "line {line}: {message}"),
            LibertyError::Pin { cell, pin, error } => {
                write!(f, "pin '{pin}' of cell '{cell}': {error}")
            }
        }
    }
}

impl std::error::Error for LibertyError {}

impl Netlist {
    /// Reads the directions of pins from a cell library, the contents of a
    /// Liberty file, as [`Netlist::set_direction`] tells them one by one. Cells
    /// that the netlist defines keep those of their ports.
    pub fn read_liberty(&mut self, library: &[u8]) -> Result<(), LibertyError> {
        let mut cells = read(library).map_err(|e| e.at_line(library))?;
        cells.retain(|cell, _| {
            let is_defined = self.module(cell).is_some() || Gate::named(cell).is_some();
            !is_defined && check_name(cell).is_ok()
        });
        for pins in cells.values_mut() {
            pins.retain(|pin, _| check_name(pin).is_ok());
        }
        let refused = |(cell, pin, error): (Arc<str>, Arc<str>, EditError)| LibertyError::Pin {
            cell: cell.to_string(),
            pin: pin.to_string(),
            error,
        };
        self.add_directions(cells).map_err(refused)
    }
}

/// What is wrong at an offset of the text.
struct Wrong {
    at: usize,
    message: String,
}

impl Wrong {
    fn at_line(self, text: &[u8]) -> LibertyError {
        let before = text.get(..self.at).unwrap_or(text);
        LibertyError::Syntax {
            line: 1 + before.iter().filter(|b| **b == b'\n').count(),
            message: self.message,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Token<'a> {
    /// A word, or what is between quotes.
    Text(&'a [u8]),
    /// One of `(){}:;,`.
    Mark(u8),
    End,
}

/// The start of a statement. That of a group ends with its `{`.
enum Statement<'a> {
    /// `name : value;`, with the first word of the value.
    Value(&'a [u8], &'a [u8]),
    /// `name (arguments);`
    List(&'a [u8], Vec<&'a [u8]>),
    /// `name (arguments) {`
    Group(&'a [u8], Vec<&'a [u8]>),
}

#[derive(Clone, Copy)]
struct Reader<'a> {
    text: &'a [u8],
    at: usize,
    /// Whether the last token is the first of its line.
    is_first: bool,
}

fn is_mark(b: u8) -> bool {
    b"(){}:;,".contains(&b)
}

/// The names in the arguments of a group or a list, which can share quotes.
fn names<'a>(arguments: &[&'a [u8]]) -> Vec<&'a str> {
    let parts = arguments
        .iter()
        .flat_map(|a| a.split(|b| b.is_ascii_whitespace() || *b == b','));
    let names = parts.filter_map(|p| std::str::from_utf8(p).ok());
    names.filter(|n| !n.is_empty()).collect()
}

fn direction(value: &[u8]) -> Option<Direction> {
    match value.trim_ascii() {
        b"input" => Some(Direction::In),
        b"output" => Some(Direction::Out),
        b"inout" => Some(Direction::InOut),
        // `internal`: nothing outside is connected to it.
        _ => None,
    }
}

fn read(text: &[u8]) -> Result<Directions, Wrong> {
    let start = if text.starts_with(b"\xef\xbb\xbf") {
        3
    } else {
        0
    };
    let mut r = Reader {
        text,
        at: start,
        is_first: true,
    };
    let mut cells = Directions::new();
    let mut found = false;
    while let Some(s) = r.statement(false)? {
        match s {
            Statement::Group(b"library", _) => {
                found = true;
                r.library(&mut cells)?;
            }
            Statement::Group(..) => r.skip_group()?,
            _ => {}
        }
    }
    match found {
        true => Ok(cells),
        false => Err(r.wrong(start, "expected 'library'")),
    }
}

impl<'a> Reader<'a> {
    fn wrong(&self, at: usize, message: &str) -> Wrong {
        Wrong {
            at,
            message: message.to_string(),
        }
    }

    fn peek_byte(&self, ahead: usize) -> Option<u8> {
        self.text.get(self.at + ahead).copied()
    }

    /// Goes over blanks and comments, and tells whether a line ended.
    fn skip_blanks(&mut self) -> Result<bool, Wrong> {
        let mut ended = false;
        loop {
            match (self.peek_byte(0), self.peek_byte(1)) {
                (Some(b'\n'), _) => {
                    ended = true;
                    self.at += 1;
                }
                (Some(b'\\'), Some(b'\n')) => self.at += 2,
                (Some(b'\\'), Some(b'\r')) if self.peek_byte(2) == Some(b'\n') => self.at += 3,
                (Some(b), _) if b.is_ascii_whitespace() => self.at += 1,
                (Some(b'/'), Some(b'*')) => self.skip_comment()?,
                (Some(b'/'), Some(b'/')) => {
                    let rest = &self.text[self.at..];
                    let line = rest.iter().position(|b| *b == b'\n');
                    self.at += line.unwrap_or(rest.len());
                }
                _ => return Ok(ended),
            }
        }
    }

    fn skip_comment(&mut self) -> Result<(), Wrong> {
        let rest = &self.text[self.at + 2..];
        let Some(end) = rest.windows(2).position(|w| w == b"*/") else {
            return Err(self.wrong(self.at, "this comment has no end"));
        };
        self.at += end + 4;
        Ok(())
    }

    /// What is between the quotes that start here.
    fn quoted(&mut self) -> Result<&'a [u8], Wrong> {
        let from = self.at + 1;
        let mut end = from;
        loop {
            match self.text.get(end) {
                Some(b'"') => break,
                Some(b'\\') => end += 2,
                Some(_) => end += 1,
                None => return Err(self.wrong(self.at, "this text has no end")),
            }
        }
        self.at = end + 1;
        Ok(&self.text[from..end])
    }

    fn next(&mut self) -> Result<Token<'a>, Wrong> {
        self.is_first = self.skip_blanks()?;
        let from = self.at;
        match self.peek_byte(0) {
            None => Ok(Token::End),
            Some(b'"') => self.quoted().map(Token::Text),
            Some(b) if is_mark(b) => {
                self.at += 1;
                Ok(Token::Mark(b))
            }
            Some(_) => {
                self.at += 1;
                while let Some(b) = self.peek_byte(0) {
                    let is_comment = b == b'/' && self.peek_byte(1) == Some(b'*');
                    if b.is_ascii_whitespace()
                        || is_mark(b)
                        || b == b'"'
                        || b == b'\\'
                        || is_comment
                    {
                        break;
                    }
                    self.at += 1;
                }
                Ok(Token::Text(&self.text[from..self.at]))
            }
        }
    }

    /// The next statement, or `None` at the end of the group or of the text.
    fn statement(&mut self, in_group: bool) -> Result<Option<Statement<'a>>, Wrong> {
        loop {
            let token = self.next()?;
            let name = match token {
                Token::Mark(b';' | b',') => continue,
                Token::Mark(b'}') if in_group => return Ok(None),
                Token::End if !in_group => return Ok(None),
                Token::End => return Err(self.wrong(self.at, "expected '}'")),
                Token::Mark(b) => {
                    let message = format!("unexpected '{}'", char::from(b));
                    return Err(self.wrong(self.at - 1, &message));
                }
                Token::Text(name) => name,
            };
            let mut ahead = *self;
            match ahead.next()? {
                Token::Mark(b':') => {
                    *self = ahead;
                    return self.value(name).map(Some);
                }
                Token::Mark(b'(') => *self = ahead,
                // The rest of a value on more than one line.
                _ => continue,
            }
            let arguments = self.arguments()?;
            let mut ahead = *self;
            if ahead.next()? != Token::Mark(b'{') {
                return Ok(Some(Statement::List(name, arguments)));
            }
            *self = ahead;
            return Ok(Some(Statement::Group(name, arguments)));
        }
    }

    /// The value after a `:`. It ends at a `;`, which many files leave out at
    /// the end of a line.
    fn value(&mut self, name: &'a [u8]) -> Result<Statement<'a>, Wrong> {
        let mut first = None;
        loop {
            let mut ahead = *self;
            let token = ahead.next()?;
            if first.is_some() && ahead.is_first || matches!(token, Token::Mark(b'}') | Token::End)
            {
                break;
            }
            *self = ahead;
            match token {
                Token::Mark(b';') => break,
                Token::Text(t) => first = first.or(Some(t)),
                _ => first = first.or(Some(b"")),
            }
        }
        Ok(Statement::Value(name, first.unwrap_or_default()))
    }

    /// The words up to the `)`.
    fn arguments(&mut self) -> Result<Vec<&'a [u8]>, Wrong> {
        let from = self.at;
        let mut found = Vec::new();
        let mut depth = 0;
        loop {
            match self.next()? {
                Token::Text(t) => found.push(t),
                Token::Mark(b'(') => depth += 1,
                Token::Mark(b')') if depth == 0 => return Ok(found),
                Token::Mark(b')') => depth -= 1,
                Token::Mark(b'{' | b'}') | Token::End => {
                    return Err(self.wrong(from, "expected ')'"));
                }
                Token::Mark(_) => {}
            }
        }
    }

    /// Goes over the rest of a group, whose `{` was read.
    fn skip_group(&mut self) -> Result<(), Wrong> {
        let from = self.at;
        let mut depth = 1;
        loop {
            match self.next()? {
                Token::Mark(b'{') => depth += 1,
                Token::Mark(b'}') => depth -= 1,
                Token::End => return Err(self.wrong(from, "this group has no end")),
                _ => {}
            }
            if depth == 0 {
                return Ok(());
            }
        }
    }

    fn library(&mut self, cells: &mut Directions) -> Result<(), Wrong> {
        while let Some(s) = self.statement(true)? {
            match s {
                Statement::Group(b"cell", arguments) => {
                    let pins = self.cell()?;
                    for name in names(&arguments) {
                        let known = cells.entry(name.into()).or_default();
                        known.extend(pins.iter().map(|(pin, d)| (Arc::from(*pin), *d)));
                    }
                }
                Statement::Group(..) => self.skip_group()?,
                _ => {}
            }
        }
        Ok(())
    }

    fn cell(&mut self) -> Result<Vec<(&'a str, Direction)>, Wrong> {
        let mut pins = Vec::new();
        while let Some(s) = self.statement(true)? {
            let Statement::Group(kind, arguments) = s else {
                continue;
            };
            let found = match kind {
                b"pin" | b"pg_pin" | b"bus" | b"bundle" => self.pin()?,
                _ => {
                    self.skip_group()?;
                    continue;
                }
            };
            let all = |names: Vec<&'a str>, d| names.into_iter().filter_map(move |n| Some((n, d?)));
            match kind {
                // Verilog names the members of a bundle, not the bundle.
                b"bundle" => {
                    pins.extend(all(found.members, found.direction));
                    pins.extend(found.inner);
                }
                // The bits of a bus are one pin in Verilog.
                b"bus" => {
                    let mut bits = found.inner.iter().map(|p| p.1);
                    let first = bits.next().filter(|d| bits.all(|other| other == *d));
                    pins.extend(all(names(&arguments), found.direction.or(first)));
                }
                _ => pins.extend(all(names(&arguments), found.direction)),
            }
        }
        Ok(pins)
    }

    /// What the group of a pin, a bus or a bundle says about directions.
    fn pin(&mut self) -> Result<Pin<'a>, Wrong> {
        let mut pin = Pin::default();
        while let Some(s) = self.statement(true)? {
            match s {
                Statement::Value(b"direction", value) => pin.direction = direction(value),
                Statement::List(b"members", arguments) => pin.members.extend(names(&arguments)),
                Statement::Group(b"pin", arguments) => {
                    let inner = self.bit()?;
                    let names = names(&arguments).into_iter();
                    pin.inner.extend(names.filter_map(|n| Some((n, inner?))));
                }
                Statement::Group(..) => self.skip_group()?,
                _ => {}
            }
        }
        Ok(pin)
    }

    /// The direction in the group of a pin inside a bus or a bundle.
    fn bit(&mut self) -> Result<Option<Direction>, Wrong> {
        let mut found = None;
        while let Some(s) = self.statement(true)? {
            match s {
                Statement::Value(b"direction", value) => found = direction(value),
                Statement::Group(..) => self.skip_group()?,
                _ => {}
            }
        }
        Ok(found)
    }
}

#[derive(Default)]
struct Pin<'a> {
    direction: Option<Direction>,
    /// The names in `members`.
    members: Vec<&'a str>,
    /// The pins inside with a direction of their own.
    inner: Vec<(&'a str, Direction)>,
}
