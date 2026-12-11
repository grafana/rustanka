//! A Jsonnet formatter whose output is byte-for-byte that of go-jsonnet's
//! formatter with its default options, which is what `tk fmt` runs.
//!
//! go-jsonnet's formatter is not width-based: it keeps the line breaks it is
//! given and normalises everything else. It works on a raw AST in which every
//! token carries the comments and whitespace before it ("fodder"), runs a
//! sequence of passes over it and unparses the result.
//!
//! This crate reuses jrsonnet's lossless rowan parser rather than porting
//! go-jsonnet's lexer and parser: the CST already holds every token and every
//! piece of trivia, so [`convert`] only has to reshape it into the Go AST and
//! rebuild each token's fodder the way go-jsonnet's lexer would have. The
//! passes, `FixIndentation` and the unparser are ports of their Go originals.
//!
//! Where go-jsonnet and jrsonnet disagree about the language itself, as
//! opposed to how to lay it out, [`Quirks`] picks a side.

mod ast;
mod checks;
mod convert;
mod fodder;
mod indent;
mod passes;
mod strings;
mod unparse;

use std::{fmt, str::FromStr};

use passes::Pass as _;

/// The indentation `formatter.DefaultOptions()` uses.
const INDENT: usize = 2;
/// The most consecutive blank lines `formatter.DefaultOptions()` keeps.
const MAX_BLANK_LINES: usize = 2;

/// How close to the end of the stack recursion may get before it moves to a
/// fresh segment, and how large each new segment is. go-jsonnet grows its
/// goroutine stacks, so nesting tk formats must not overflow here.
const RED_ZONE: usize = 128 * 1024;
const STACK_SEGMENT: usize = 2 * 1024 * 1024;

/// Runs `f`, on a new stack segment if this one is nearly used up. Every
/// recursion over the tree goes through it.
fn grow<R>(f: impl FnOnce() -> R) -> R {
	stacker::maybe_grow(RED_ZONE, STACK_SEGMENT, f)
}

/// Whose reading of the language to follow where go-jsonnet and jrsonnet
/// disagree. Layout is go-jsonnet's either way.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Quirks {
	/// go-jsonnet's, as `tk fmt`: digit separators are dropped (`1_000` is
	/// `1000`), and `x in super.y` and an operator run together with a unary
	/// one (`a==-1`) are parse errors.
	#[default]
	Go,
	/// jrsonnet's: digit separators are kept, `x in super.y` is
	/// `x in (super.y)`, and `a==-1` is `a == -1`.
	Jrsonnet,
}

impl Quirks {
	pub const NAMES: [&str; 2] = ["go", "jrsonnet"];
}

impl FromStr for Quirks {
	type Err = String;

	fn from_str(s: &str) -> Result<Self, Self::Err> {
		match s {
			"go" => Ok(Self::Go),
			"jrsonnet" => Ok(Self::Jrsonnet),
			_ => Err(format!("unknown quirks {s:?}, expected go or jrsonnet")),
		}
	}
}

impl fmt::Display for Quirks {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(match self {
			Self::Go => "go",
			Self::Jrsonnet => "jrsonnet",
		})
	}
}

/// A file that could not be parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
	/// Byte offset into the source.
	pub offset: usize,
	pub message: String,
}

impl Error {
	fn at(offset: usize, message: String) -> Self {
		Self { offset, message }
	}

	/// Renders the error as `name:line:column message`.
	pub fn display<'a>(&'a self, filename: &'a str, source: &'a str) -> impl fmt::Display + 'a {
		struct Located<'a>(&'a Error, &'a str, &'a str);
		impl fmt::Display for Located<'_> {
			fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
				let Self(error, filename, source) = self;
				let before = &source[..error.offset.min(source.len())];
				let line = before.matches('\n').count() + 1;
				let column = before.len() - before.rfind('\n').map_or(0, |i| i + 1) + 1;
				write!(f, "{filename}:{line}:{column} {}", error.message)
			}
		}
		Located(self, filename, source)
	}
}

impl fmt::Display for Error {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{} (at byte {})", self.message, self.offset)
	}
}

impl std::error::Error for Error {}

/// Formats Jsonnet source as `formatter.Format(…, formatter.DefaultOptions())`,
/// reading the language as `quirks` says.
pub fn format(source: &str, quirks: Quirks) -> Result<String, Error> {
	let (file, errors) = jrsonnet_rowan_parser::parse(source);
	if let Some(error) = errors.first() {
		return Err(Error::at(
			error.range.start().into(),
			error.error.to_string(),
		));
	}
	checks::Checks::run(source, &file, quirks)?;
	let (mut root, mut final_fodder) = convert::Converter::convert(source, &file, quirks)?;

	// The order of `FormatNode`.
	passes::sort_imports(&mut root);
	let open = root.open_fodder_mut();
	while open
		.0
		.first()
		.is_some_and(|f| f.kind == fodder::Kind::LineEnd)
	{
		open.0.remove(0);
	}
	passes::EnforceMaxBlankLines(MAX_BLANK_LINES).file(&mut root, &mut final_fodder);
	passes::FixNewlines.file(&mut root, &mut final_fodder);
	passes::FixTrailingCommas.file(&mut root, &mut final_fodder);
	passes::FixParens.file(&mut root, &mut final_fodder);
	passes::RemovePlusObject.file(&mut root, &mut final_fodder);
	passes::NoRedundantSliceColon.file(&mut root, &mut final_fodder);
	passes::PrettyFieldNames.file(&mut root, &mut final_fodder);
	passes::EnforceStringStyle.file(&mut root, &mut final_fodder);
	passes::EnforceCommentStyle::default().file(&mut root, &mut final_fodder);
	indent::FixIndentation::run(&mut root, &mut final_fodder, INDENT);
	if let Some(last) = final_fodder.0.last_mut() {
		last.blanks = 0;
	}

	Ok(unparse::Unparser::run(&root, &final_fodder))
}

#[cfg(test)]
mod tests;
