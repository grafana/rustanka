//! go-jsonnet's "fodder": the whitespace and comments between two tokens.
//!
//! The model and its helpers mirror `ast/fodder.go`, and [`Fodder::lex`] mirrors
//! the whitespace and comment handling of go-jsonnet's lexer, so every fodder
//! element has exactly the shape go-jsonnet would have given it.

use std::mem;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
	/// A line ending, optionally preceded by a single `//` or `#` comment.
	LineEnd,
	/// A `/* comment */` in the middle of a line.
	Interstitial,
	/// One or more lines of comment, each on its own line.
	Paragraph,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Element {
	pub kind: Kind,
	pub blanks: usize,
	pub indent: usize,
	pub comment: Vec<String>,
}

impl Element {
	pub fn new(kind: Kind, blanks: usize, indent: usize, comment: Vec<String>) -> Self {
		Self {
			kind,
			blanks,
			indent,
			comment,
		}
	}

	fn count_newlines(&self) -> usize {
		match self.kind {
			Kind::Interstitial => 0,
			Kind::LineEnd => 1,
			Kind::Paragraph => self.comment.len() + self.blanks,
		}
	}
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fodder(pub Vec<Element>);

impl Fodder {
	pub fn is_empty(&self) -> bool {
		self.0.is_empty()
	}

	pub fn first_is_newline(&self) -> bool {
		self.0.first().is_some_and(|e| e.kind != Kind::Interstitial)
	}

	/// Whether any element other than an interstitial is present.
	pub fn has_newlines(&self) -> bool {
		self.0.iter().any(|e| e.kind != Kind::Interstitial)
	}

	pub fn count_newlines(&self) -> usize {
		self.0.iter().map(Element::count_newlines).sum()
	}

	fn has_clean_endline(&self) -> bool {
		self.0.last().is_some_and(|e| e.kind != Kind::Interstitial)
	}

	/// `FodderAppend`: appends while keeping a line end from following
	/// another line end or a paragraph.
	pub fn push(&mut self, elem: Element) {
		if self.has_clean_endline() && elem.kind == Kind::LineEnd {
			if elem.comment.is_empty() {
				let back = self.0.last_mut().expect("has a clean endline");
				back.indent = elem.indent;
				back.blanks += elem.blanks;
			} else {
				self.0.push(Element::new(
					Kind::Paragraph,
					elem.blanks,
					elem.indent,
					elem.comment,
				));
			}
		} else {
			if !self.has_clean_endline() && elem.kind == Kind::Paragraph {
				self.0
					.push(Element::new(Kind::LineEnd, 0, elem.indent, Vec::new()));
			}
			self.0.push(elem);
		}
	}

	/// `FodderConcat`.
	pub fn concat(mut self, other: Self) -> Self {
		if self.is_empty() {
			return other;
		}
		let mut rest = other.0.into_iter();
		if let Some(first) = rest.next() {
			self.push(first);
		}
		self.0.extend(rest);
		self
	}

	/// `FodderMoveFront`: moves `front` to the front of `self`.
	pub fn move_front(&mut self, front: &mut Self) {
		let back = mem::take(self);
		*self = mem::take(front).concat(back);
	}

	pub fn ensure_clean_newline(&mut self) {
		if !self.has_clean_endline() {
			self.push(Element::new(Kind::LineEnd, 0, 0, Vec::new()));
		}
	}

	/// Builds the fodder go-jsonnet's lexer produces for `source[start..end]`,
	/// which must hold nothing but whitespace and comments. `at_eof` says the gap
	/// runs to the end of the file, where trailing whitespace is discarded.
	pub fn lex(source: &str, start: usize, end: usize, at_eof: bool) -> Self {
		GapLexer {
			source,
			pos: start,
			end,
			fresh_line: source[..start]
				.bytes()
				.rev()
				.take_while(|b| *b != b'\n')
				.all(is_whitespace),
			fodder: Self::default(),
		}
		.run(at_eof)
	}
}

const fn is_whitespace(b: u8) -> bool {
	matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}

const fn is_horizontal_whitespace(b: u8) -> bool {
	matches!(b, b' ' | b'\t' | b'\r')
}

struct GapLexer<'a> {
	source: &'a str,
	pos: usize,
	end: usize,
	/// Whether nothing but whitespace precedes `pos` on its line.
	fresh_line: bool,
	fodder: Fodder,
}

impl GapLexer<'_> {
	fn rest(&self) -> &str {
		&self.source[self.pos..self.end]
	}

	fn add(&mut self, kind: Kind, blanks: usize, indent: usize, comment: Vec<String>) {
		self.fodder
			.0
			.push(Element::new(kind, blanks, indent, comment));
	}

	/// `lexWhitespace`: the number of newlines, and the indentation after the last.
	fn whitespace(&mut self) -> (usize, usize) {
		let (mut newlines, mut indent) = (0, 0);
		while let Some(&b) = self.rest().as_bytes().first() {
			match b {
				b'\n' => {
					newlines += 1;
					indent = 0;
					self.fresh_line = true;
				}
				b' ' => indent += 1,
				b'\t' => indent += 8,
				b'\r' => {}
				_ => break,
			}
			self.pos += 1;
		}
		(newlines, indent)
	}

	fn run(mut self, at_eof: bool) -> Fodder {
		loop {
			let (newlines, indent) = self.whitespace();
			if self.pos == self.end {
				if !at_eof && newlines > 0 {
					self.add(Kind::LineEnd, newlines - 1, indent, Vec::new());
				}
				return self.fodder;
			}
			if newlines > 0 {
				self.add(Kind::LineEnd, newlines - 1, indent, Vec::new());
			}
			if self.rest().starts_with("/*") {
				self.c_comment();
			} else {
				self.line_comment();
			}
		}
	}

	/// `//` and `#` comments, which carry their own line ending.
	fn line_comment(&mut self) {
		let fresh = self.fresh_line;
		self.fresh_line = false;
		let len = self.rest().find('\n').unwrap_or_else(|| self.rest().len());
		let text = self.rest()[..len]
			.trim_end_matches(|c: char| c.is_ascii() && is_horizontal_whitespace(c as u8));
		let text = text.to_owned();
		self.pos += len;
		let (newlines, indent) = self.whitespace();
		let kind = if fresh {
			Kind::Paragraph
		} else {
			Kind::LineEnd
		};
		self.add(kind, newlines.saturating_sub(1), indent, vec![text]);
	}

	/// `/* */` comments: interstitial when on one line, a paragraph otherwise.
	fn c_comment(&mut self) {
		let line_start = self.source[..self.pos].rfind('\n').map_or(0, |i| i + 1);
		let margin = self.pos - line_start;
		self.fresh_line = false;
		let len = self.rest()[2..]
			.find("*/")
			.map_or_else(|| self.rest().len(), |i| i + 4);
		let comment = self.rest()[..len].to_owned();
		self.pos += len;
		let (newlines, indent) = self.whitespace();
		if !comment.contains('\n') {
			self.add(Kind::Interstitial, 0, 0, vec![comment]);
			if newlines > 0 {
				self.add(Kind::LineEnd, newlines - 1, indent, Vec::new());
			}
			return;
		}
		// go-jsonnet also pads lines when every one starts with `*`, but the first
		// line always starts with `/*`, so that never happens.
		let lines = comment
			.split('\n')
			.map(|l| strip_whitespace(l, margin))
			.collect();
		let (newlines, indent) = if newlines == 0 {
			(1, 0)
		} else {
			(newlines, indent)
		};
		self.fodder
			.push(Element::new(Kind::Paragraph, newlines - 1, indent, lines));
	}
}

/// `stripWhitespace`: strips up to `margin` leading and all trailing horizontal
/// whitespace, counting in characters as go-jsonnet does.
fn strip_whitespace(s: &str, margin: usize) -> String {
	let is_ws = |c: char| matches!(c, ' ' | '\t' | '\r');
	let chars: Vec<char> = s.chars().collect();
	let mut i = 0;
	while i < chars.len() && is_ws(chars[i]) && i < margin {
		i += 1;
	}
	let mut j = chars.len();
	while j > i && is_ws(chars[j - 1]) {
		j -= 1;
	}
	chars[i..j].iter().collect()
}
