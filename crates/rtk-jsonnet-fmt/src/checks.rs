//! What go-jsonnet refuses to parse but the rowan parser accepts.
//!
//! Each of these is visible in the tokens alone, so they are checked before
//! conversion rather than threaded through it.

use jrsonnet_rowan_parser::{
	AstNode, AstToken, SyntaxElement, SyntaxKind, SyntaxToken,
	nodes::{SourceFile, Trivia},
};

use crate::{Error, Quirks};

use SyntaxKind::*;

/// A file's significant tokens, in order.
pub struct Checks<'a> {
	source: &'a str,
	tokens: Vec<SyntaxToken>,
}

impl<'a> Checks<'a> {
	/// Fails on the first construct go-jsonnet would refuse. Lexer errors and
	/// computed imports are refused whatever the quirks, since every Jsonnet
	/// implementation refuses them.
	pub fn run(source: &'a str, file: &SourceFile, quirks: Quirks) -> Result<(), Error> {
		let mut tokens = Vec::new();
		for token in file
			.syntax()
			.descendants_with_tokens()
			.filter_map(SyntaxElement::into_token)
		{
			// rowan keeps an unterminated `/*` as trivia and reports nothing.
			if let Some(description) = token.kind().error_description() {
				return Err(Error::at(start(&token), description.to_owned()));
			}
			if !Trivia::can_cast(token.kind()) {
				tokens.push(token);
			}
		}

		let checks = Self { source, tokens };
		checks.computed_imports()?;
		if quirks == Quirks::Go {
			checks.suffixed_in_super()?;
			checks.collapsed_operators()?;
		}
		Ok(())
	}

	/// go-jsonnet parses everything after `import` as the path, so a path
	/// followed by an operator or a suffix is a computed import.
	fn computed_imports(&self) -> Result<(), Error> {
		for window in self.tokens.windows(3) {
			let [import, path, next] = window else {
				unreachable!("windows of three");
			};
			if matches!(import.kind(), IMPORT_KW | IMPORTSTR_KW | IMPORTBIN_KW)
				&& matches!(
					path.kind(),
					STRING_DOUBLE
						| STRING_SINGLE
						| STRING_DOUBLE_VERBATIM
						| STRING_SINGLE_VERBATIM
						| STRING_BLOCK
				)
				&& matches!(
					next.kind(),
					OR | NULL_COAELSE
						| AND
						| BIT_OR
						| BIT_XOR
						| BIT_AND
						| EQ
						| NE
						| LT
						| GT
						| LE
						| GE
						| LHS
						| RHS
						| PLUS
						| MINUS
						| MUL
						| DIV
						| MODULO
						| IN_KW
						| DOT
						| L_BRACK
						| L_PAREN
						| L_BRACE
				) {
				return Err(Error::at(
					start(import),
					"Computed imports are not allowed".to_owned(),
				));
			}
		}
		Ok(())
	}

	/// go-jsonnet ends `x in super` there, so a suffix after it is an error;
	/// jrsonnet reads `x in super.y` as `x in (super.y)`.
	fn suffixed_in_super(&self) -> Result<(), Error> {
		for window in self.tokens.windows(3) {
			let [in_kw, super_kw, next] = window else {
				unreachable!("windows of three");
			};
			// A comprehension's `for x in super.y` is fine.
			if in_kw.kind() == IN_KW
				&& in_kw.parent().is_some_and(|p| p.kind() == EXPR_BINARY)
				&& super_kw.kind() == SUPER_KW
				&& matches!(next.kind(), DOT | L_BRACK | L_PAREN | L_BRACE)
			{
				return Err(Error::at(
					start(next),
					format!("Did not expect: {:?}", next.text()),
				));
			}
		}
		Ok(())
	}

	/// go-jsonnet lexes operators differently from jrsonnet, and refuses
	/// whatever it cuts into different tokens.
	///
	/// Its lexer takes a run of symbol characters as one operator, stopping
	/// before any `/` and before `|||`. A run ending in `+ - ~ ! $` must be
	/// wound back to keep it from swallowing a unary operator, but a bug winds
	/// it back all the way, to its first character. So `==-` lexes as `=`,
	/// `=`, `-` and `a==-1` fails to parse, while `$*1` lexes as the operator
	/// `$*`. jrsonnet lexes those as `==`, `-` and `$`, `*`.
	///
	/// jrsonnet lexes a field's `+:::` one character at a time, where go
	/// needs one token, and either is fine for a slice's `::`.
	fn collapsed_operators(&self) -> Result<(), Error> {
		let is_symbols =
			|t: &SyntaxToken| t.text().bytes().all(|b| b"!$:~+-&|^=<>*/%".contains(&b));
		let mut i = 0;
		while i < self.tokens.len() {
			if !is_symbols(&self.tokens[i]) {
				i += 1;
				continue;
			}
			let first = i;
			while let Some(next) = self.tokens.get(i + 1)
				&& start(next) == end(&self.tokens[i])
				&& is_symbols(next)
			{
				i += 1;
			}
			let run = &self.tokens[first..=i];
			i += 1;
			let (run_start, run_end) = (start(&run[0]), end(&run[run.len() - 1]));

			let mut ours = Self::operators(run);
			let mut theirs = self.go_operators(run_start, run_end).flat_map(|(s, e)| {
				let slice_colons = &self.source[s..e] == "::"
					&& run.iter().any(|t| {
						start(t) == s && t.parent().is_some_and(|p| p.kind() == SLICE_DESC)
					});
				let split = if slice_colons { s + 1 } else { e };
				[(s, split), (split, e)].into_iter().filter(|(s, e)| s < e)
			});
			loop {
				let (a, b) = (ours.next(), theirs.next());
				if a == b {
					if a.is_none() {
						break;
					}
					continue;
				}
				let lexed: Vec<_> = self
					.go_operators(run_start, run_end)
					.map(|(s, e)| &self.source[s..e])
					.collect();
				return Err(Error::at(
					b.or(a).map_or(run_start, |(s, _)| s),
					format!(
						"go-jsonnet lexes {:?} as {}",
						&self.source[run_start..run_end],
						lexed.join(" "),
					),
				));
			}
		}
		Ok(())
	}

	/// The spans of the operators go-jsonnet needs `run` to be: jrsonnet's
	/// tokens, with a field's `+` and colons as one.
	fn operators(run: &[SyntaxToken]) -> impl Iterator<Item = (usize, usize)> {
		let visibility = |t: &SyntaxToken| {
			t.parent()
				.filter(|p| t.kind() == COLON && p.kind() == VISIBILITY)
		};
		let mut tokens = run.iter().peekable();
		std::iter::from_fn(move || {
			let token = tokens.next()?;
			let mut group = visibility(token);
			if group.is_none() && token.kind() == PLUS {
				group = tokens.peek().and_then(|next| visibility(next));
			}
			let mut span = (start(token), end(token));
			if let Some(group) = group {
				while let Some(next) = tokens.next_if(|t| visibility(t).as_ref() == Some(&group)) {
					span.1 = end(next);
				}
			}
			Some(span)
		})
	}

	/// The spans go-jsonnet's `lexSymbol` cuts `start..end`, a run of symbol
	/// characters, into.
	fn go_operators(&self, start: usize, end: usize) -> impl Iterator<Item = (usize, usize)> {
		let bytes = self.source.as_bytes();
		let mut at = start;
		std::iter::from_fn(move || {
			if at >= end {
				return None;
			}
			let token = at;
			at += 1;
			while at < end
				&& bytes[at] != b'/'
				&& !(bytes[at] == b'|' && bytes.get(at + 1) == Some(&b'|'))
			{
				at += 1;
			}
			if at - token > 1 && matches!(bytes[at - 1], b'+' | b'-' | b'~' | b'!' | b'$') {
				at = token + 1;
			}
			Some((token, at))
		})
	}
}

fn start(token: &SyntaxToken) -> usize {
	token.text_range().start().into()
}

fn end(token: &SyntaxToken) -> usize {
	token.text_range().end().into()
}
