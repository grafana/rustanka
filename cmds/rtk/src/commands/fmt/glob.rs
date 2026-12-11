//! `github.com/gobwas/glob` v0.2.3, as `tk fmt` uses it for `--exclude`:
//! `glob.Compile(pattern)` with no separators, so `*` and `**` both match
//! anything at all, `/` included.
//!
//! Everything is ported, line for line where it matters: the lexer and parser
//! (`syntax/`), the compiler and its optimisations (`compiler/compiler.go`),
//! and the matchers (`match/`). gobwas's bugs are its behaviour, so they are
//! kept, and a pattern is answered as gobwas answers it rather than as its
//! syntax suggests. Only the separator-free paths are ported: without
//! separators `Any` always becomes `Super`, so `Any`, `PrefixAny` and
//! `SuffixAny` never arise.
//!
//! Go indexes strings by byte and gobwas mixes byte and rune counts freely,
//! slicing through the middle of a rune where it miscounts. Matching therefore
//! works on bytes, decoding them as Go does: an invalid byte is U+FFFD one
//! byte wide, while `utf8.RuneLen` of U+FFFD is still three.
//!
//! Where gobwas panics while matching, which would crash tk, the match is
//! [`Panic`] and the exclude does not match.

use std::{borrow::Cow, collections::VecDeque};

use anyhow::{anyhow, Result};
use smallvec::{smallvec, SmallVec};

/// An exclusion glob, matched as gobwas v0.2.3 matches one compiled without
/// separators.
///
/// Its syntax is gobwas's lexer and parser, so patterns are refused with the
/// same messages: `\` escapes the next character, inside a class too, and a
/// trailing one is dropped; a class is an optional `!` (`^` is a literal) and
/// then *either* one range `a-z` *or* a list in which `-` is a literal; an
/// unclosed `{` is closed at the end of the pattern; `}` and `,` are literals
/// outside braces; and U+FFFD is refused, being what Go reads invalid UTF-8
/// as.
///
/// Its matching is gobwas's compiler and matchers, so their bugs come along:
/// text, `*`, text checks a prefix and a suffix that may overlap, an empty
/// `{}` next to anything else matches nothing or panics, a group's length is
/// misjudged when an alternative has none, and fixed-length patterns confuse
/// bytes with characters. A pattern on which gobwas panics matches nothing.
pub(super) enum Exclude<'a> {
	/// A pattern gobwas compiles to `Text`, matched by equality, and borrowed
	/// unless it held an escape.
	Literal(Cow<'a, str>),
	Glob(Matcher<'a>),
}

impl<'a> Exclude<'a> {
	pub(super) fn compile(pattern: &'a str) -> Result<Self> {
		Ok(match Parser::parse(pattern)?.compile() {
			Matcher::Text { text, .. } => Self::Literal(text),
			matcher => Self::Glob(matcher),
		})
	}

	pub(super) fn matches(&self, path: impl AsRef<[u8]>) -> bool {
		let path = path.as_ref();
		match self {
			Self::Literal(literal) => literal.as_bytes() == path,
			// tk would crash where gobwas panics; matching nothing is kinder.
			Self::Glob(matcher) => matcher.matches(path).unwrap_or(false),
		}
	}
}

/// How close to the end of the stack recursion may get before it moves to a
/// fresh segment, and how large each new segment is. Go grows its goroutine
/// stacks, so gobwas nests braces as deeply as it is asked to.
const RED_ZONE: usize = 64 * 1024;
const STACK_SEGMENT: usize = 1024 * 1024;

/// Runs `f`, on a new stack segment if this one is nearly used up.
fn grow<R>(f: impl FnOnce() -> R) -> R {
	stacker::maybe_grow(RED_ZONE, STACK_SEGMENT, f)
}

/// Go's `utf8.RuneError`, which a literal U+FFFD also decodes as.
const RUNE_ERROR: char = '\u{FFFD}';

/// gobwas's lexer's end of input, which a NUL also reads as.
const EOF: char = '\0';

// --- Lexer: syntax/lexer/lexer.go -------------------------------------------

#[derive(Debug)]
enum Token<'a> {
	Eof,
	Error(&'static str),
	Text(Cow<'a, str>),
	Any,
	Super,
	Single,
	Not,
	Separator,
	RangeOpen,
	RangeClose,
	RangeLo(char),
	RangeHi(char),
	RangeBetween,
	TermsOpen,
	TermsClose,
}

const IN_TEXT_BREAKERS: &[char] = &['?', '*', '[', '{'];
const IN_TERMS_BREAKERS: &[char] = &['?', '*', '[', '{', '}', ','];

struct Lexer<'a> {
	data: &'a str,
	pos: usize,
	err: Option<&'static str>,
	tokens: VecDeque<Token<'a>>,
	terms_level: usize,
	last_rune: char,
	last_rune_size: usize,
	has_rune: bool,
}

impl<'a> Lexer<'a> {
	fn new(data: &'a str) -> Self {
		Self {
			data,
			pos: 0,
			err: None,
			tokens: VecDeque::with_capacity(4),
			terms_level: 0,
			last_rune: EOF,
			last_rune_size: 0,
			has_rune: false,
		}
	}

	/// An error wins over any tokens already queued, so a class that fails
	/// to lex never delivers its `[`.
	fn next(&mut self) -> Token<'a> {
		loop {
			if let Some(err) = self.err {
				return Token::Error(err);
			}
			if let Some(token) = self.tokens.pop_front() {
				return token;
			}
			self.fetch_item();
		}
	}

	fn peek(&mut self) -> (char, usize) {
		let Some(r) = self.data[self.pos..].chars().next() else {
			return (EOF, 0);
		};
		if r == RUNE_ERROR {
			self.err = Some("could not read rune");
			return (EOF, 0);
		}
		(r, r.len_utf8())
	}

	fn read(&mut self) -> char {
		if self.has_rune {
			self.has_rune = false;
			self.pos += self.last_rune_size;
			return self.last_rune;
		}
		let (r, size) = self.peek();
		self.pos += size;
		self.last_rune = r;
		self.last_rune_size = size;
		r
	}

	fn unread(&mut self) {
		if self.has_rune {
			self.err = Some("could not unread rune");
			return;
		}
		self.pos -= self.last_rune_size;
		self.has_rune = true;
	}

	fn fetch_item(&mut self) {
		let r = self.read();
		let in_terms = self.terms_level > 0;
		match r {
			EOF => self.tokens.push_back(Token::Eof),
			'{' => {
				self.terms_level += 1;
				self.tokens.push_back(Token::TermsOpen);
			}
			',' if in_terms => self.tokens.push_back(Token::Separator),
			'}' if in_terms => {
				self.tokens.push_back(Token::TermsClose);
				self.terms_level -= 1;
			}
			'[' => {
				self.tokens.push_back(Token::RangeOpen);
				self.fetch_range();
			}
			'?' => self.tokens.push_back(Token::Single),
			'*' => {
				if self.read() == '*' {
					self.tokens.push_back(Token::Super);
				} else {
					self.unread();
					self.tokens.push_back(Token::Any);
				}
			}
			_ => {
				self.unread();
				self.fetch_text(if in_terms {
					IN_TERMS_BREAKERS
				} else {
					IN_TEXT_BREAKERS
				});
			}
		}
	}

	fn fetch_range(&mut self) {
		let (mut want_hi, mut want_close, mut seen_not) = (false, false, false);
		loop {
			let r = self.read();
			if r == EOF {
				self.err = Some("unexpected end of input");
				return;
			}
			if want_close {
				if r == ']' {
					self.tokens.push_back(Token::RangeClose);
				} else {
					self.err = Some("expected close range character");
				}
				return;
			}
			if want_hi {
				self.tokens.push_back(Token::RangeHi(r));
				want_close = true;
				continue;
			}
			if !seen_not && r == '!' {
				self.tokens.push_back(Token::Not);
				seen_not = true;
				continue;
			}
			let (n, w) = self.peek();
			if n == '-' {
				self.pos += w;
				self.tokens.push_back(Token::RangeLo(r));
				self.tokens.push_back(Token::RangeBetween);
				want_hi = true;
				continue;
			}
			self.unread();
			self.fetch_text(&[']']);
			want_close = true;
		}
	}

	/// Text up to a breaker, borrowed from the pattern unless it held an
	/// escape.
	fn fetch_text(&mut self, breakers: &[char]) {
		let start = self.pos;
		let mut end = start;
		let mut owned: Option<String> = None;
		let mut escaped = false;
		loop {
			let r = self.read();
			if r == EOF {
				break;
			}
			if !escaped {
				if r == '\\' {
					escaped = true;
					owned.get_or_insert_with(|| self.data[start..end].to_owned());
					continue;
				}
				if breakers.contains(&r) {
					self.unread();
					break;
				}
			}
			escaped = false;
			match &mut owned {
				Some(text) => text.push(r),
				None => end = self.pos,
			}
		}
		let text = owned.map_or(Cow::Borrowed(&self.data[start..end]), Cow::Owned);
		if !text.is_empty() {
			self.tokens.push_back(Token::Text(text));
		}
	}
}

// --- Parser: syntax/ast/ ----------------------------------------------------

/// gobwas's `ast.Node`, whose children only `Pattern` and `AnyOf` have.
#[derive(Debug, PartialEq)]
struct Node<'a> {
	kind: Kind<'a>,
	children: Vec<Self>,
}

#[derive(Debug, PartialEq)]
enum Kind<'a> {
	Nothing,
	Pattern,
	List { chars: Cow<'a, str>, not: bool },
	Range { lo: char, hi: char, not: bool },
	Text(Cow<'a, str>),
	Any,
	Super,
	Single,
	AnyOf,
}

impl<'a> Node<'a> {
	fn new(kind: Kind<'a>, children: Vec<Self>) -> Self {
		Self { kind, children }
	}

	fn leaf(kind: Kind<'a>) -> Self {
		Self::new(kind, Vec::new())
	}
}

/// `ast.Parse`. gobwas links each node to its parent; here the open nodes are
/// a stack instead, alternating `Pattern` and `AnyOf` from the root down, and
/// a node joins its parent when it closes.
struct Parser<'a> {
	lexer: Lexer<'a>,
	open: Vec<Node<'a>>,
}

impl<'a> Parser<'a> {
	fn parse(pattern: &'a str) -> Result<Node<'a>> {
		let mut parser = Self {
			lexer: Lexer::new(pattern),
			open: vec![Node::leaf(Kind::Pattern)],
		};
		parser.main()?;
		// An unclosed `{` is closed by the end of the pattern.
		while parser.open.len() > 1 {
			parser.close();
		}
		Ok(parser
			.open
			.pop()
			.unwrap_or_else(|| Node::leaf(Kind::Pattern)))
	}

	fn insert(&mut self, node: Node<'a>) {
		if let Some(parent) = self.open.last_mut() {
			parent.children.push(node);
		}
	}

	/// Closes the innermost open node into its parent.
	fn close(&mut self) {
		if let Some(node) = self.open.pop() {
			self.insert(node);
		}
	}

	/// `parserMain`. The lexer only emits `,` and `}` inside braces, so the
	/// innermost open node is a `Pattern` inside an `AnyOf` when they arrive.
	fn main(&mut self) -> Result<()> {
		loop {
			match self.lexer.next() {
				Token::Eof => return Ok(()),
				Token::Error(err) => return Err(anyhow!(err)),
				Token::Text(text) => self.insert(Node::leaf(Kind::Text(text))),
				Token::Any => self.insert(Node::leaf(Kind::Any)),
				Token::Super => self.insert(Node::leaf(Kind::Super)),
				Token::Single => self.insert(Node::leaf(Kind::Single)),
				Token::RangeOpen => {
					let range = self.range()?;
					self.insert(range);
				}
				Token::TermsOpen => {
					self.open.push(Node::leaf(Kind::AnyOf));
					self.open.push(Node::leaf(Kind::Pattern));
				}
				Token::Separator => {
					self.close();
					self.open.push(Node::leaf(Kind::Pattern));
				}
				Token::TermsClose => {
					self.close();
					self.close();
				}
				// Unreachable: `parserRange` consumes these.
				token => return Err(anyhow!("unexpected token: {token:?}")),
			}
		}
	}

	/// `parserRange`, after a `[`.
	fn range(&mut self) -> Result<Node<'a>> {
		let (mut not, mut lo, mut hi) = (false, EOF, EOF);
		let mut chars = Cow::Borrowed("");
		loop {
			match self.lexer.next() {
				// Unreachable: the lexer reports the end of input itself.
				Token::Eof => return Err(anyhow!("unexpected end")),
				Token::Error(err) => return Err(anyhow!(err)),
				Token::Not => not = true,
				Token::RangeLo(r) => lo = r,
				Token::RangeHi(r) => {
					hi = r;
					if hi < lo {
						return Err(anyhow!(
							"hi character '{hi}' should be greater than lo '{lo}'"
						));
					}
				}
				Token::Text(text) => chars = text,
				Token::RangeClose => {
					let is_range = lo != EOF && hi != EOF;
					let is_chars = !chars.is_empty();
					if is_chars == is_range {
						return Err(anyhow!("could not parse range"));
					}
					return Ok(Node::leaf(if is_range {
						Kind::Range { lo, hi, not }
					} else {
						Kind::List { chars, not }
					}));
				}
				_ => {}
			}
		}
	}
}

// --- Compiler: compiler/compiler.go -----------------------------------------

impl<'a> Node<'a> {
	/// `compile`, with no separators.
	fn compile(self) -> Matcher<'a> {
		grow(|| {
			let matcher = match self.kind {
				Kind::AnyOf => {
					// Not optimized here, but by whoever compiled it as a child.
					return match self.minimize_any_of() {
						Ok(node) => node.compile(),
						Err(node) => Matcher::AnyOf(node.compile_children()),
					};
				}
				Kind::Pattern if self.children.is_empty() => Matcher::Nothing,
				Kind::Pattern => {
					Matcher::compile_matchers(Matcher::minimize(self.compile_children()))
				}
				// `Any` without separators optimizes to `Super`.
				Kind::Any | Kind::Super => Matcher::Super,
				Kind::Single => Matcher::Single,
				Kind::Nothing => Matcher::Nothing,
				Kind::List { chars, not } => Matcher::List { chars, not },
				Kind::Range { lo, hi, not } => Matcher::Range { lo, hi, not },
				Kind::Text(text) => Matcher::text(text),
			};
			matcher.optimize()
		})
	}

	/// `compileTreeChildren`.
	fn compile_children(self) -> Vec<Matcher<'a>> {
		self.children
			.into_iter()
			.map(|child| child.compile().optimize())
			.collect()
	}

	/// `minimizeTreeAnyOf`: factors out what every alternative starts or ends
	/// with. The node comes back unchanged where there is nothing to factor.
	fn minimize_any_of(self) -> Result<Self, Self> {
		if !self.children.iter().all(|c| c.kind == Kind::Pattern) {
			return Err(self);
		}
		let (left_count, right_count) = Self::common_children(&self.children);
		if left_count == 0 && right_count == 0 {
			return Err(self);
		}
		let least = Self::least_children(&self.children);

		let (mut common_left, mut common_right) = (Vec::new(), Vec::new());
		let mut any_of: Vec<Self> = Vec::new();
		for (k, child) in self.children.into_iter().enumerate() {
			let mut children = child.children;
			let right = children.split_off(children.len() - right_count);
			let reuse = children.split_off(left_count);
			if k == least {
				(common_left, common_right) = (children, right);
			}
			// An alternative reduced away entirely by the common parts.
			let node = if reuse.is_empty() {
				Self::leaf(Kind::Nothing)
			} else {
				Self::new(Kind::Pattern, reuse)
			};
			if !any_of.contains(&node) {
				any_of.push(node);
			}
		}

		let mut result = Vec::with_capacity(3);
		if left_count > 0 {
			result.push(Self::new(Kind::Pattern, common_left));
		}
		match any_of.len() {
			1 if any_of[0].kind != Kind::Nothing => result.extend(any_of.pop()),
			n if n > 1 => result.push(Self::new(Kind::AnyOf, any_of)),
			_ => {}
		}
		if right_count > 0 {
			result.push(Self::new(Kind::Pattern, common_right));
		}
		Ok(Self::new(Kind::Pattern, result))
	}

	/// `commonChildren`: how many children every node starts with in common,
	/// and how many it ends with.
	fn common_children(nodes: &[Self]) -> (usize, usize) {
		if nodes.len() <= 1 {
			return (0, 0);
		}
		let idx = Self::least_children(nodes);
		let tree = &nodes[idx].children;
		let tree_length = tree.len();

		let mut left_count = 0;
		let mut last_right = tree_length;
		let (mut break_left, mut break_right) = (false, false);
		let mut common_total = 0;
		let (mut i, mut j) = (0, tree_length as isize - 1);
		while common_total < tree_length && j >= 0 && !(break_left && break_right) {
			let ju = j as usize;
			let (tree_left, tree_right) = (&tree[i], &tree[ju]);
			for (k, node) in nodes.iter().enumerate() {
				if break_left && break_right {
					break;
				}
				if k == idx {
					continue;
				}
				let rest_left = &node.children[i];
				let rest_right = &node.children[ju + node.children.len() - tree_length];
				break_left = break_left || tree_left != rest_left;
				// Disable searching for right common parts if the left part
				// already overlaps.
				break_right = break_right || (!break_left && j <= i as isize);
				break_right = break_right || tree_right != rest_right;
			}
			if !break_left {
				common_total += 1;
				left_count += 1;
			}
			if !break_right {
				common_total += 1;
				last_right = ju;
			}
			i += 1;
			j -= 1;
		}
		(left_count, tree_length - last_right)
	}

	/// `leastChildren`: the first node with the fewest children.
	fn least_children(nodes: &[Self]) -> usize {
		let mut least = 0;
		for (i, node) in nodes.iter().enumerate() {
			if node.children.len() < nodes[least].children.len() {
				least = i;
			}
		}
		least
	}
}

/// What `glueMatchers` would make of a run of matchers, worked out before
/// anything is built, since `minimizeMatchers` asks of every run.
enum Glue {
	/// `glueMatchersAsEvery`: only `Super`, `Single` and negated lists that
	/// share their "separators", which for a list are its characters.
	Every { has_super: bool, min: usize },
	/// `glueMatchersAsRow`: every matcher has a length, summed here.
	Row(isize),
}

impl Glue {
	fn of(matchers: &[Matcher<'_>]) -> Option<Self> {
		if matchers.len() <= 1 {
			return None;
		}
		Self::every(matchers).or_else(|| Self::row(matchers))
	}

	fn every(matchers: &[Matcher<'_>]) -> Option<Self> {
		let (mut has_super, mut min) = (false, 0);
		let mut separator = "";
		for (i, matcher) in matchers.iter().enumerate() {
			let sep = match matcher {
				Matcher::Super => {
					has_super = true;
					""
				}
				Matcher::Single => {
					min += 1;
					""
				}
				Matcher::List { chars, not: true } => {
					min += 1;
					&**chars
				}
				_ => return None,
			};
			if i == 0 {
				separator = sep;
			}
			if sep != separator {
				return None;
			}
		}
		Some(Self::Every { has_super, min })
	}

	fn row(matchers: &[Matcher<'_>]) -> Option<Self> {
		let mut length = 0;
		for matcher in matchers {
			match matcher.len() {
				-1 => return None,
				l => length += l,
			}
		}
		Some(Self::Row(length))
	}

	fn len(&self) -> isize {
		match self {
			// `Super`, `Min` or an `EveryOf`, none of which has a length.
			Self::Every { .. } => -1,
			Self::Row(length) => *length,
		}
	}

	/// Builds the glued matcher out of the run it was worked out from.
	fn build<'a>(self, mut matchers: Vec<Matcher<'a>>) -> Matcher<'a> {
		match self {
			Self::Row(length) => Matcher::Row {
				matchers,
				runes: length,
			},
			Self::Every { has_super, min } => {
				if min == 0 {
					return Matcher::Super;
				}
				// The shared separator is the first list's characters, if any.
				let separator = match matchers.swap_remove(0) {
					Matcher::List { chars, .. } => chars,
					_ => Cow::Borrowed(""),
				};
				if has_super && separator.is_empty() {
					return Matcher::Min(min);
				}
				let mut every = vec![Matcher::Min(min)];
				if !has_super {
					every.push(Matcher::Max(min));
				}
				if !separator.is_empty() {
					every.push(Matcher::Contains {
						needle: separator,
						not: true,
					});
				}
				Matcher::EveryOf(every)
			}
		}
	}
}

impl<'a> Matcher<'a> {
	fn text(text: Cow<'a, str>) -> Self {
		let runes = text.chars().count() as isize;
		Self::Text { text, runes }
	}

	/// `NewBTree`. Its lengths are worked out here and never again, not even
	/// once its branches are optimized.
	fn btree(value: Self, left: Option<Self>, right: Option<Self>) -> Self {
		let value_length = value.len();
		let left_length = left.as_ref().map_or(0, Self::len);
		let right_length = right.as_ref().map_or(0, Self::len);
		let len_ok = value_length != -1
			&& !(left.is_some() && left_length == -1)
			&& !(right.is_some() && right_length == -1);
		Self::BTree(Box::new(BTree {
			value,
			left,
			right,
			left_length,
			right_length,
			length: if len_ok {
				left_length + value_length + right_length
			} else {
				-1
			},
		}))
	}

	/// `compileMatchers`: glued if the whole run can be, otherwise a tree
	/// around the last of the longest fixed-length matchers.
	fn compile_matchers(mut matchers: Vec<Self>) -> Self {
		if matchers.len() <= 1 {
			// A pattern always has a child, so there is always one here.
			return matchers.pop().unwrap_or(Self::Nothing);
		}
		if let Some(glue) = Glue::of(&matchers) {
			return glue.build(matchers);
		}

		let mut found = None;
		let mut max_len = -1;
		for (i, matcher) in matchers.iter().enumerate() {
			let l = matcher.len();
			if l != -1 && l >= max_len {
				max_len = l;
				found = Some(i);
			}
		}

		let Some(idx) = found else {
			// No matcher with a static length.
			let rest = matchers.split_off(1);
			let first = matchers.swap_remove(0);
			return Self::btree(first, None, Some(Self::compile_matchers(rest)));
		};
		let right = matchers.split_off(idx + 1);
		let value = matchers.swap_remove(idx);
		let left = (!matchers.is_empty()).then(|| Self::compile_matchers(matchers));
		let right = (!right.is_empty()).then(|| Self::compile_matchers(right));
		Self::btree(value, left, right)
	}

	/// `minimizeMatchers`: glues the run that is longest, or failing that
	/// the one with the greatest length, and repeats.
	fn minimize(mut matchers: Vec<Self>) -> Vec<Self> {
		loop {
			let mut done: Option<Glue> = None;
			let (mut left, mut right, mut count) = (0, 0, 0);
			let n = matchers.len();
			for l in 0..n {
				for r in (l + 1..=n).rev() {
					let Some(glued) = Glue::of(&matchers[l..r]) else {
						continue;
					};
					let swap = match &done {
						None => true,
						Some(done) => {
							let (cl, gl) = (done.len(), glued.len());
							(cl > -1 && gl > -1 && gl > cl) || count < r - l
						}
					};
					if swap {
						done = Some(glued);
						(left, right, count) = (l, r, r - l);
					}
				}
			}
			let Some(glue) = done else {
				return matchers;
			};
			let rest = matchers.split_off(right);
			let run = matchers.split_off(left);
			matchers.push(glue.build(run));
			matchers.extend(rest);
			if matchers.len() == n {
				return matchers;
			}
		}
	}

	/// `optimizeMatcher`, less what only separators make possible.
	fn optimize(self) -> Self {
		match self {
			Self::AnyOf(mut matchers) if matchers.len() == 1 => {
				matchers.pop().unwrap_or(Self::Nothing)
			}
			Self::List { chars, not: false } if chars.chars().count() == 1 => Self::text(chars),
			Self::BTree(mut tree) => {
				tree.left = tree.left.take().map(Self::optimize);
				tree.right = tree.right.take().map(Self::optimize);
				match tree.simplify() {
					Some(simpler) => simpler,
					None => Self::BTree(tree),
				}
			}
			matcher => matcher,
		}
	}
}

// --- Matchers: match/*.go ---------------------------------------------------

/// Where gobwas indexes a string out of range while matching, which panics.
#[derive(Debug)]
pub(super) struct Panic;

/// Lengths a match can end at, relative to where it starts.
type Segments = SmallVec<[usize; 2]>;

/// One of gobwas's matchers. Lengths are in runes, or -1 for none, and are
/// compared against bytes wherever gobwas does.
#[derive(Debug)]
pub(super) enum Matcher<'a> {
	Text {
		text: Cow<'a, str>,
		runes: isize,
	},
	Super,
	/// `?`, with no separators to refuse.
	Single,
	List {
		chars: Cow<'a, str>,
		not: bool,
	},
	Range {
		lo: char,
		hi: char,
		not: bool,
	},
	Nothing,
	Prefix(Cow<'a, str>),
	Suffix(Cow<'a, str>),
	PrefixSuffix(Cow<'a, str>, Cow<'a, str>),
	Contains {
		needle: Cow<'a, str>,
		not: bool,
	},
	Min(usize),
	Max(usize),
	Row {
		matchers: Vec<Self>,
		runes: isize,
	},
	BTree(Box<BTree<'a>>),
	AnyOf(Vec<Self>),
	EveryOf(Vec<Self>),
}

#[derive(Debug)]
pub(super) struct BTree<'a> {
	value: Matcher<'a>,
	left: Option<Matcher<'a>>,
	right: Option<Matcher<'a>>,
	left_length: isize,
	right_length: isize,
	length: isize,
}

impl<'a> BTree<'a> {
	/// The `BTree` half of `optimizeMatcher`, once its branches are
	/// optimized: text between nothing and `Super`s, or after a prefix or
	/// before a suffix, becomes a simpler matcher, taken out of the tree.
	fn simplify(&mut self) -> Option<Matcher<'a>> {
		use std::mem::take;
		use Matcher::{Prefix, Suffix, Super, Text};
		let Text { text, runes } = &mut self.value else {
			return None;
		};
		Some(match (&mut self.left, &mut self.right) {
			(None, None) => Text {
				text: take(text),
				runes: *runes,
			},
			(Some(Super), Some(Super)) => Matcher::Contains {
				needle: take(text),
				not: false,
			},
			(Some(Super), None) => Suffix(take(text)),
			(None, Some(Super)) => Prefix(take(text)),
			(None, Some(Suffix(suffix))) => Matcher::PrefixSuffix(take(text), take(suffix)),
			(Some(Prefix(prefix)), None) => Matcher::PrefixSuffix(take(prefix), take(text)),
			_ => return None,
		})
	}
}

impl Matcher<'_> {
	/// `Len`: a length in runes, or -1.
	fn len(&self) -> isize {
		match self {
			Self::Text { runes, .. } | Self::Row { runes, .. } => *runes,
			Self::Single | Self::List { .. } | Self::Range { .. } => 1,
			Self::Nothing => 0,
			Self::BTree(tree) => tree.length,
			// gobwas starts from -1 and takes the next length whenever it
			// holds -1, so an alternative without a length is forgotten as
			// soon as another follows it: `{*b,x}` has length 1.
			Self::AnyOf(matchers) => {
				let mut l = -1;
				for matcher in matchers {
					let ml = matcher.len();
					if l == -1 {
						l = ml;
					} else if ml == -1 || l != ml {
						return -1;
					}
				}
				l
			}
			// Only ever adds to a positive length, starting from zero.
			Self::EveryOf(matchers) => {
				let mut l = 0;
				for matcher in matchers {
					let ml = matcher.len();
					if l > 0 {
						l += ml;
					} else {
						return -1;
					}
				}
				l
			}
			Self::Super
			| Self::Prefix(_)
			| Self::Suffix(_)
			| Self::PrefixSuffix(..)
			| Self::Contains { .. }
			| Self::Min(_)
			| Self::Max(_) => -1,
		}
	}

	/// `Match`.
	fn matches(&self, s: &[u8]) -> Result<bool, Panic> {
		Ok(match self {
			Self::Text { text, .. } => s == text.as_bytes(),
			Self::Super => true,
			// What is not one rune is refused; nothing at all is accepted.
			Self::Single => s.len() <= s.decode_rune().1,
			Self::List { chars, not } => {
				let (r, w) = s.decode_rune();
				s.len() <= w && chars.contains(r) != *not
			}
			Self::Range { lo, hi, not } => {
				let (r, w) = s.decode_rune();
				s.len() <= w && (*lo <= r && r <= *hi) != *not
			}
			Self::Nothing => s.is_empty(),
			Self::Prefix(prefix) => s.starts_with(prefix.as_bytes()),
			Self::Suffix(suffix) => s.ends_with(suffix.as_bytes()),
			Self::PrefixSuffix(prefix, suffix) => {
				s.starts_with(prefix.as_bytes()) && s.ends_with(suffix.as_bytes())
			}
			Self::Contains { needle, not } => s.index(needle.as_bytes()).is_some() != *not,
			// At least as many runes as the limit, which is never zero.
			Self::Min(limit) => *limit > 0 && s.runes().nth(*limit - 1).is_some(),
			Self::Max(limit) => s.runes().nth(*limit).is_none(),
			Self::Row { matchers, runes } => {
				Self::row_len_ok(s, *runes) && Self::row_match_all(matchers, s)?
			}
			Self::BTree(tree) => grow(|| tree.matches(s))?,
			Self::AnyOf(matchers) => {
				for matcher in matchers {
					if grow(|| matcher.matches(s))? {
						return Ok(true);
					}
				}
				false
			}
			Self::EveryOf(matchers) => {
				for matcher in matchers {
					if !matcher.matches(s)? {
						return Ok(false);
					}
				}
				true
			}
		})
	}

	/// `Index`: where in `s` the first match starts, and the lengths it can
	/// have from there.
	fn index(&self, s: &[u8]) -> Result<Option<(usize, Segments)>, Panic> {
		Ok(match self {
			Self::Text { text, .. } => s.index(text.as_bytes()).map(|i| (i, smallvec![text.len()])),
			Self::Super => Some((0, s.runes().map(|(i, _)| i).chain([s.len()]).collect())),
			Self::Single => s.runes().next().map(|(i, r)| (i, smallvec![r.len_utf8()])),
			Self::List { chars, not } => s
				.runes()
				.find(|&(_, r)| *not != chars.contains(r))
				.map(|(i, r)| (i, smallvec![r.len_utf8()])),
			Self::Range { lo, hi, not } => s
				.runes()
				.find(|&(_, r)| *not != (*lo <= r && r <= *hi))
				.map(|(i, r)| (i, smallvec![r.len_utf8()])),
			Self::Nothing => Some((0, smallvec![0])),
			Self::Prefix(prefix) => s.index(prefix.as_bytes()).map(|idx| {
				let length = prefix.len();
				let sub = s.get(idx + length..).unwrap_or_default();
				let segments = [length]
					.into_iter()
					.chain(sub.runes().map(|(i, r)| length + i + r.len_utf8()))
					.collect();
				(idx, segments)
			}),
			Self::Suffix(suffix) => s
				.index(suffix.as_bytes())
				.map(|idx| (0, smallvec![idx + suffix.len()])),
			Self::PrefixSuffix(prefix, suffix) => Self::prefix_suffix_index(prefix, suffix, s),
			Self::Contains { needle, not } => Self::contains_index(needle, *not, s),
			Self::Min(limit) => {
				// gobwas's `len(s) - limit + 1 <= 0`, in bytes.
				if s.len() < *limit {
					return Ok(None);
				}
				let segments: Segments = s
					.runes()
					.enumerate()
					.filter(|&(count, _)| count + 1 >= *limit)
					.map(|(_, (i, r))| i + r.len_utf8())
					.collect();
				(!segments.is_empty()).then_some((0, segments))
			}
			Self::Max(limit) => Some((
				0,
				[0].into_iter()
					.chain(s.runes().take(*limit).map(|(i, r)| i + r.len_utf8()))
					.collect(),
			)),
			Self::Row { matchers, runes } => {
				for (i, _) in s.runes() {
					if ((s.len() - i) as isize) < *runes {
						break;
					}
					if Self::row_match_all(matchers, &s[i..])? {
						// The length in runes, used as one in bytes.
						return Ok(Some((i, smallvec![*runes as usize])));
					}
				}
				None
			}
			// gobwas's own "todo?": a tree is never found inside a string.
			Self::BTree(_) => None,
			Self::AnyOf(matchers) => Self::any_of_index(matchers, s)?,
			Self::EveryOf(matchers) => Self::every_of_index(matchers, s)?,
		})
	}

	fn prefix_suffix_index(prefix: &str, suffix: &str, s: &[u8]) -> Option<(usize, Segments)> {
		let prefix_idx = s.index(prefix.as_bytes())?;
		let suffix_len = suffix.len();
		if suffix_len == 0 {
			return Some((prefix_idx, smallvec![s.len() - prefix_idx]));
		}
		if s.len() - prefix_idx == 0 {
			return None;
		}
		// Every place the suffix ends, after the prefix *starts*.
		let mut segments = Segments::new();
		let mut sub = &s[prefix_idx..];
		while let Some(suffix_idx) = sub.last_index(suffix.as_bytes()) {
			segments.push(suffix_idx + suffix_len);
			sub = &sub[..suffix_idx];
		}
		if segments.is_empty() {
			return None;
		}
		segments.reverse();
		Some((prefix_idx, segments))
	}

	fn contains_index(needle: &str, not: bool, s: &[u8]) -> Option<(usize, Segments)> {
		let idx = s.index(needle.as_bytes());
		let (offset, s) = if !not {
			let offset = idx? + needle.len();
			if s.len() <= offset {
				return Some((0, smallvec![offset]));
			}
			(offset, &s[offset..])
		} else {
			(0, idx.map_or(s, |idx| &s[..idx]))
		};
		let segments = s
			.runes()
			.map(|(i, _)| offset + i)
			.chain([offset + s.len()])
			.collect();
		Some((0, segments))
	}

	fn any_of_index(matchers: &[Self], s: &[u8]) -> Result<Option<(usize, Segments)>, Panic> {
		let mut found: Option<(usize, Segments)> = None;
		for matcher in matchers {
			let Some((idx, seg)) = grow(|| matcher.index(s))? else {
				continue;
			};
			match &mut found {
				Some((index, _)) if idx > *index => {}
				Some((index, segments)) if idx == *index => Self::append_merge(segments, &seg),
				_ => found = Some((idx, seg)),
			}
		}
		Ok(found)
	}

	/// `appendMerge`: merges `sub` into `target`, both meant to be sorted
	/// and unique.
	fn append_merge(target: &mut Segments, sub: &[usize]) {
		let mut out = Segments::with_capacity(target.len() + sub.len());
		let (mut x, mut y) = (0, 0);
		while x < target.len() || y < sub.len() {
			if x >= target.len() {
				out.extend_from_slice(&sub[y..]);
				break;
			}
			if y >= sub.len() {
				out.extend_from_slice(&target[x..]);
				break;
			}
			let (xv, yv) = (target[x], sub[y]);
			if xv <= yv {
				out.push(xv);
				x += 1;
				y += usize::from(xv == yv);
			} else {
				out.push(yv);
				y += 1;
			}
		}
		*target = out;
	}

	fn every_of_index(matchers: &[Self], s: &[u8]) -> Result<Option<(usize, Segments)>, Panic> {
		let (mut index, mut offset) = (0, 0);
		let mut current = Segments::new();
		let mut sub = s;
		for (i, matcher) in matchers.iter().enumerate() {
			let Some((idx, seg)) = matcher.index(sub)? else {
				return Ok(None);
			};
			if i == 0 {
				current.extend_from_slice(&seg);
			} else {
				let delta = index as isize - (idx + offset) as isize;
				let next: Segments = current
					.iter()
					.flat_map(|&ex| {
						seg.iter()
							.filter(move |&&n| ex as isize + delta == n as isize)
					})
					.copied()
					.collect();
				if next.is_empty() {
					return Ok(None);
				}
				current = next;
			}
			index = idx + offset;
			sub = &s[index..];
			offset += idx;
		}
		Ok(Some((index, current)))
	}

	/// `Row.lenOk`: exactly as many runes as the row is long.
	fn row_len_ok(s: &[u8], runes: isize) -> bool {
		let mut i = 0;
		for _ in s.runes() {
			i += 1;
			if i > runes {
				return false;
			}
		}
		runes == i
	}

	/// `Row.matchAll`: each matcher against as many runes as its length.
	fn row_match_all(matchers: &[Self], s: &[u8]) -> Result<bool, Panic> {
		let mut idx = 0;
		for matcher in matchers {
			let length = matcher.len();
			let (mut next, mut i) = (0, 0);
			for (n, _) in s[idx..].runes() {
				next = n;
				i += 1;
				if i == length {
					break;
				}
			}
			if i < length {
				return Ok(false);
			}
			// One byte past where the last rune starts, which cuts through a
			// wider rune, and runs off the end for a matcher of no length with
			// nothing left to match, such as the `Nothing` of `a{}`: there Go
			// panics.
			let end = idx + next + 1;
			let part = s.get(idx..end).ok_or(Panic)?;
			if !grow(|| matcher.matches(part))? {
				return Ok(false);
			}
			idx = end;
		}
		Ok(true)
	}
}

impl BTree<'_> {
	/// `BTree.Match`, which finds the value and tries both sides of it. Its
	/// lengths are in runes but cut bytes.
	fn matches(&self, s: &[u8]) -> Result<bool, Panic> {
		let input_len = s.len() as isize;
		if self.length != -1 && self.length > input_len {
			return Ok(false);
		}
		let mut offset = self.left_length.max(0);
		let limit = if self.right_length >= 0 {
			input_len - self.right_length
		} else {
			input_len
		};
		while offset < limit {
			let (o, l) = (offset as usize, limit as usize);
			let Some((index, segments)) = self.value.index(&s[o..l])? else {
				return Ok(false);
			};
			let start = o + index;
			let left = match &self.left {
				Some(left) => left.matches(&s[..start])?,
				None => start == 0,
			};
			if left {
				for &length in segments.iter().rev() {
					let r = s.get(start + length..).unwrap_or_default();
					let right = match &self.right {
						Some(right) => right.matches(r)?,
						None => r.is_empty(),
					};
					if right {
						return Ok(true);
					}
				}
			}
			offset = (start + s[start..].decode_rune().1) as isize;
		}
		Ok(false)
	}
}

/// What gobwas asks of Go's strings, on bytes that need not be UTF-8: Go
/// slices strings anywhere, and gobwas does where it miscounts.
trait GoString {
	/// `utf8.DecodeRune`: U+FFFD of width 0 for nothing, and of width 1 for
	/// a byte that does not start a valid encoding.
	fn decode_rune(&self) -> (char, usize);
	/// `for i, r := range s`.
	fn runes(&self) -> Runes<'_>;
	/// `strings.Index`.
	fn index(&self, needle: &[u8]) -> Option<usize>;
	/// `strings.LastIndex`.
	fn last_index(&self, needle: &[u8]) -> Option<usize>;
}

impl GoString for [u8] {
	fn decode_rune(&self) -> (char, usize) {
		let Some(&first) = self.first() else {
			return (RUNE_ERROR, 0);
		};
		let width = match first {
			0x00..=0x7f => return (char::from(first), 1),
			0xc2..=0xdf => 2,
			0xe0..=0xef => 3,
			0xf0..=0xf4 => 4,
			_ => return (RUNE_ERROR, 1),
		};
		match self.get(..width).map(std::str::from_utf8) {
			Some(Ok(rune)) => (rune.chars().next().unwrap_or(RUNE_ERROR), width),
			_ => (RUNE_ERROR, 1),
		}
	}

	fn runes(&self) -> Runes<'_> {
		Runes { s: self, pos: 0 }
	}

	fn index(&self, needle: &[u8]) -> Option<usize> {
		if needle.is_empty() {
			return Some(0);
		}
		self.windows(needle.len()).position(|w| w == needle)
	}

	fn last_index(&self, needle: &[u8]) -> Option<usize> {
		if needle.is_empty() {
			return Some(self.len());
		}
		self.windows(needle.len()).rposition(|w| w == needle)
	}
}

/// The byte offset and rune of each rune in a Go string.
struct Runes<'a> {
	s: &'a [u8],
	pos: usize,
}

impl Iterator for Runes<'_> {
	type Item = (usize, char);

	fn next(&mut self) -> Option<Self::Item> {
		let i = self.pos;
		let (r, width) = self.s.get(i..).filter(|s| !s.is_empty())?.decode_rune();
		self.pos += width;
		Some((i, r))
	}
}
