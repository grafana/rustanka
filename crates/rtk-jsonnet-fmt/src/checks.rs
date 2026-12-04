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

	/// go-jsonnet lexes a run of symbol characters as one operator, and winds a
	/// run ending in `+ - ~ ! $` back to its first character. A bug in that
	/// loop winds it back all the way, so `==-` lexes as `=`, `=`, `-`, and
	/// `a==-1` fails to parse. jrsonnet lexes it as `==`, `-`.
	///
	/// Splitting a run into single characters only parses where `::` is two
	/// slice colons, as in `a[1::-1]`.
	fn collapsed_operators(&self) -> Result<(), Error> {
		let is_symbols =
			|t: &SyntaxToken| t.text().bytes().all(|b| b"!$:~+-&|^=<>*/%".contains(&b));
		let mut i = 0;
		while i < self.tokens.len() {
			let first = &self.tokens[i];
			if !is_symbols(first) {
				i += 1;
				continue;
			}
			let mut last = i;
			while let Some(next) = self.tokens.get(last + 1)
				&& start(next) == end(&self.tokens[last])
				&& is_symbols(next)
			{
				last += 1;
			}
			let run = &self.source[start(first)..end(&self.tokens[last])];
			let head = run.trim_end_matches(['+', '-', '~', '!', '$']);
			let in_slice = first.parent().is_some_and(|p| p.kind() == SLICE_DESC);
			if head.len() >= 2 && head.len() < run.len() && !(head == "::" && in_slice) {
				return Err(Error::at(
					start(first),
					format!("go-jsonnet lexes {run:?} one character at a time"),
				));
			}
			i = last + 1;
		}
		Ok(())
	}
}

fn start(token: &SyntaxToken) -> usize {
	token.text_range().start().into()
}

fn end(token: &SyntaxToken) -> usize {
	token.text_range().end().into()
}
