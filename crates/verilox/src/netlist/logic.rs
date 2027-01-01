// SPDX-License-Identifier: Apache-2.0
//! What a module does besides connecting instances and nets, as text in which
//! the names of nets are open.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use verilox_codegen::internal::{closed_ident, MARKS};

use super::{Cell, Module, Net, NetBit, NetId};

/// A part of a text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Part {
    Text(String),
    /// The name of a net.
    Net(NetId),
    /// A net of one bit, or a bit of a wider one that took its place.
    Bit(NetId, u32),
    /// The name of something that the text of the module declares.
    Own(Arc<str>),
}

/// How a net is declared that is more than a wire with a range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Declared {
    /// The keyword of a variable that is a plain vector: `reg` or `logic`.
    pub variable: Option<&'static str>,
    /// Whether a net is wired-or or wired-and.
    pub wired: Option<bool>,
    pub ty: Option<Type>,
    /// `= value` of a variable.
    pub initial: Vec<Part>,
}

/// A type that is not written as a range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Type {
    pub text: Vec<Part>,
    /// Unpacked dimensions, after the name.
    pub after: String,
    /// All dimensions down to a bit, the outermost first.
    pub dims: Vec<(i64, i64)>,
    /// How many of them are unpacked.
    pub unpacked: usize,
    /// Whether every vector can be assigned to it.
    pub is_vector: bool,
    /// Whether it is an enum, or an array of one.
    pub is_enum: bool,
    pub is_four_state: bool,
}

/// What a text does with a net.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Role {
    Drives,
    Reads,
    Unknown,
}

/// Bits `low..end` of a net that a text uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Access {
    pub net: NetId,
    pub low: u32,
    pub end: u32,
    pub role: Role,
}

/// A text of a module: an item, or its declarations.
#[derive(Clone, Debug)]
pub(super) struct Piece {
    pub parts: Vec<Part>,
    /// What it instantiates.
    pub cells: Vec<Cell>,
    pub uses: Vec<Access>,
    /// Whether it names something by a path.
    pub has_paths: bool,
}

/// The texts of a module.
#[derive(Clone, Debug, Default)]
pub(super) struct Logic {
    /// Imports, types, parameters and functions, written before the nets.
    pub head: Vec<Piece>,
    /// Other declarations, written after the nets.
    pub declarations: Vec<Piece>,
    pub items: Vec<Piece>,
    /// The items that use a net.
    on: HashMap<NetId, Vec<u32>>,
    /// Nets that a declaration names.
    pub named: HashSet<NetId>,
    /// What the texts declare in the module.
    pub own: HashSet<Arc<str>>,
    /// The other names in the texts, which would hide a net of the name.
    pub words: HashSet<Arc<str>>,
    /// Those among them that the module does not declare.
    pub outside: HashSet<Arc<str>>,
}

impl Net {
    pub(super) fn is_variable(&self) -> bool {
        self.declared.as_ref().is_some_and(|d| d.variable.is_some())
    }

    pub(super) fn ty(&self) -> Option<&Type> {
        self.declared.as_ref()?.ty.as_ref()
    }

    pub(super) fn wired(&self) -> Option<bool> {
        self.declared.as_ref()?.wired
    }

    /// Whether a net or a constant of any type can be put in its place.
    pub(super) fn is_plain(&self) -> bool {
        self.declared.is_none()
    }

    /// Whether text that names `self` means the same with the name of `other`.
    pub(super) fn is_like(&self, other: &Net) -> bool {
        // The types of two modules can have one name.
        let of_module = |ty: &Type| ty.text.iter().any(|p| matches!(p, Part::Own(_)));
        self.width == other.width
            && self.range == other.range
            && self.signed == other.signed
            && self.ty() == other.ty()
            && !self.ty().is_some_and(of_module)
    }
}

impl Piece {
    /// The nets that the text names.
    pub fn nets(&self) -> impl Iterator<Item = NetId> + '_ {
        self.parts.iter().filter_map(|p| match p {
            Part::Net(net) | Part::Bit(net, _) => Some(*net),
            _ => None,
        })
    }

    pub fn names(&self, net: NetId) -> bool {
        self.nets().any(|n| n == net)
    }

    /// Whether the text has a name of its own that would hide a net `name`.
    pub fn hides(&self, name: &str) -> bool {
        self.parts.iter().any(|p| match p {
            Part::Text(text) => words(text).iter().any(|w| **w == *name),
            _ => false,
        })
    }

    /// The name of the net `old` is replaced by that of `new`.
    pub fn rename(&mut self, old: NetId, new: &Part) {
        for part in &mut self.parts {
            if matches!(part, Part::Net(n) | Part::Bit(n, _) if *n == old) {
                *part = new.clone();
            }
        }
        let place = match *new {
            Part::Net(net) => (net, 0),
            Part::Bit(net, bit) => (net, bit),
            _ => return,
        };
        for a in self.uses.iter_mut().filter(|a| a.net == old) {
            (a.net, a.low, a.end) = (place.0, a.low + place.1, a.end + place.1);
        }
    }
}

impl Logic {
    pub fn all(&self) -> impl Iterator<Item = &Piece> {
        let declarations = self.head.iter().chain(&self.declarations);
        declarations.chain(&self.items)
    }

    pub fn has_paths(&self) -> bool {
        self.all().any(|p| p.has_paths)
    }

    pub fn is_taken(&self, name: &str) -> bool {
        self.own.contains(name) || self.words.contains(name)
    }

    /// Whether a text that names `net` has a name of its own that would hide a
    /// net `name`.
    pub fn hides(&self, net: NetId, name: &str) -> bool {
        self.words.contains(name) && self.all().any(|p| p.names(net) && p.hides(name))
    }

    /// The items that use `net`.
    pub fn on(&self, net: NetId) -> &[u32] {
        self.on.get(&net).map_or(&[], Vec::as_slice)
    }

    /// Whether a text uses `net` or names it.
    pub fn uses(&self, net: NetId) -> bool {
        !self.on(net).is_empty() || self.named.contains(&net)
    }

    fn note(&mut self, parts: &[Part]) {
        for part in parts {
            match part {
                Part::Text(text) => self.words.extend(words(text)),
                Part::Own(name) => {
                    self.own.insert(name.clone());
                }
                _ => {}
            }
        }
    }

    /// Notes the names in the declaration of a net.
    pub fn note_net(&mut self, net: &Net) {
        if let Some(d) = &net.declared {
            self.note(&d.initial);
            if let Some(ty) = &d.ty {
                self.note(&ty.text);
            }
        }
    }

    pub fn push_head(&mut self, piece: Piece) {
        self.note(&piece.parts);
        self.named.extend(piece.nets());
        self.head.push(piece);
    }

    pub fn push_declaration(&mut self, piece: Piece) {
        self.note(&piece.parts);
        self.named.extend(piece.nets());
        self.declarations.push(piece);
    }

    pub fn push_item(&mut self, piece: Piece) {
        self.note(&piece.parts);
        let number = self.items.len() as u32;
        let used = piece.uses.iter().map(|a| a.net);
        let nets: HashSet<NetId> = piece.nets().chain(used).collect();
        for net in nets {
            self.on.entry(net).or_default().push(number);
        }
        self.items.push(piece);
    }

    /// Puts `new` in the place of the net `old` in an item.
    pub fn move_item(&mut self, item: u32, old: NetId, new: &Part) {
        let Some(piece) = self.items.get_mut(item as usize) else {
            return;
        };
        piece.rename(old, new);
        if let Some(on) = self.on.get_mut(&old) {
            on.retain(|i| *i != item);
        }
        if let Part::Net(net) | Part::Bit(net, _) = new {
            let on = self.on.entry(*net).or_default();
            if !on.contains(&item) {
                on.push(item);
            }
        }
    }
}

impl Module {
    pub(super) fn text_of(&self, parts: &[Part]) -> String {
        let mut out = String::new();
        for part in parts {
            let name = match part {
                Part::Text(text) => {
                    // An escaped name ends with a blank.
                    let blank = out.ends_with(' ') && text.starts_with([' ', '\n']);
                    if blank {
                        out.pop();
                    }
                    out.push_str(text);
                    continue;
                }
                Part::Net(net) => closed_ident(&self[*net].name),
                Part::Bit(net, bit) => super::write::bits(self, &[NetBit::Net(*net, *bit)]),
                Part::Own(name) => closed_ident(name),
            };
            out.push_str(&name);
        }
        out
    }
}

/// The parts of a text of the elaborated Verilog, where `part` tells what a
/// marked name is. `None` when the marks do not match.
pub(super) fn parts(text: &str, mut part: impl FnMut(&str) -> Part) -> Option<Vec<Part>> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once(MARKS[0]) {
        let (name, after) = after.split_once(MARKS[1])?;
        if name.contains(MARKS[0]) || before.contains(MARKS[1]) {
            return None;
        }
        if !before.is_empty() {
            found.push(Part::Text(before.to_string()));
        }
        found.push(part(name));
        rest = after;
    }
    if rest.contains(MARKS[1]) {
        return None;
    }
    if !rest.is_empty() {
        found.push(Part::Text(rest.to_string()));
    }
    Some(found)
}

/// The identifiers in a text, without keywords and what follows a period or
/// the name of a package.
pub(super) fn words(text: &str) -> Vec<Arc<str>> {
    let in_name = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '$';
    let mut found = Vec::new();
    let mut rest = text;
    let mut is_member = false;
    while let Some(c) = rest.chars().next() {
        let length = |end: Option<usize>| end.unwrap_or(rest.len());
        let end = match c {
            'a'..='z' | 'A'..='Z' | '_' => length(rest.find(|c| !in_name(c))),
            '\\' => length(rest.find(char::is_whitespace)),
            // A number, or a system name.
            '0'..='9' | '\'' | '$' => {
                let tail = &rest[1..];
                let of = |c: char| in_name(c) || matches!(c, '\'' | '?' | '.');
                1 + tail.find(|c| !of(c)).unwrap_or(tail.len())
            }
            '"' => {
                let mut escaped = false;
                let close = |c: char| {
                    let closes = c == '"' && !escaped;
                    escaped = c == '\\' && !escaped;
                    closes
                };
                rest[1..].find(close).map_or(rest.len(), |k| k + 2)
            }
            ':' if rest.starts_with("::") => 2,
            c => c.len_utf8(),
        };
        let word = &rest[..end];
        let name = match c {
            '\\' => Some(&word[1..]),
            'a'..='z' | 'A'..='Z' | '_' => Some(word).filter(|w| closed_ident(w) == **w),
            _ => None,
        };
        found.extend(name.filter(|_| !is_member).map(Arc::from));
        if !c.is_whitespace() {
            is_member = matches!(word, "." | "::");
        }
        rest = &rest[end..];
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Vec<String> {
        words(text).iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn words_are_the_names_that_are_not_keywords_or_members() {
        assert_eq!(found("always @(posedge clk) q <= s.d;"), ["clk", "q", "s"]);
        assert_eq!(found("x = 4'b01xz + 8 'hff + 1.5e3 + y;"), ["x", "y"]);
        assert_eq!(found("$display(\"a \\\" b\", c);"), ["c"]);
        assert_eq!(found("\\a.b [3] = '1 ? \\c  : d;"), ["a.b", "c", "d"]);
        assert_eq!(found("x = \"open"), ["x"]);
        assert_eq!(found("p::state_t a ? b : c"), ["p", "a", "b", "c"]);
    }

    #[test]
    fn marked_names_are_parts_and_unmatched_marks_are_refused() {
        let own = |n: &str| Part::Own(n.into());
        let text = |t: &str| Part::Text(t.to_string());
        let read = |t: &str| parts(t, own);
        let expected = vec![text("a = "), own("b.c"), text(";")];
        assert_eq!(read("a = \u{1}b.c\u{2};"), Some(expected));
        assert_eq!(read("\u{1}b"), None);
        assert_eq!(read("b\u{2}"), None);
        assert_eq!(read("\u{1}a\u{1}b\u{2}"), None);
    }
}
