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

mod ast;
mod convert;
mod fodder;
mod indent;
mod passes;
mod strings;
mod unparse;

use std::fmt;

use passes::Pass as _;

/// The indentation `formatter.DefaultOptions()` uses.
const INDENT: usize = 2;
/// The most consecutive blank lines `formatter.DefaultOptions()` keeps.
const MAX_BLANK_LINES: usize = 2;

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

/// Formats Jsonnet source as `formatter.Format(…, formatter.DefaultOptions())`.
pub fn format(source: &str) -> Result<String, Error> {
	let (file, errors) = jrsonnet_rowan_parser::parse(source);
	if let Some(error) = errors.first() {
		return Err(Error::at(
			error.range.start().into(),
			error.error.to_string(),
		));
	}
	let (mut root, mut final_fodder) = convert::Converter::convert(source, &file)?;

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
