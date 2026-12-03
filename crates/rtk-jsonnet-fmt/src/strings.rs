//! String literal helpers, after go-jsonnet's `internal/parser/string_util.go`.

use std::fmt::Write as _;

/// `StringUnescape`.
pub fn unescape(s: &str) -> Result<String, String> {
	let mut out = String::with_capacity(s.len());
	let mut chars = s.chars();
	while let Some(c) = chars.next() {
		if c != '\\' {
			out.push(c);
			continue;
		}
		let escaped = chars
			.next()
			.ok_or("Truncated escape sequence in string literal.")?;
		out.push(match escaped {
			'"' | '\'' | '\\' | '/' => escaped,
			'b' => '\u{8}',
			'f' => '\u{c}',
			'n' => '\n',
			'r' => '\r',
			't' => '\t',
			'u' => {
				let mut code = hex4(&mut chars)?;
				if (0xd800..0xe000).contains(&code) {
					if chars.next() != Some('\\') || chars.next() != Some('u') {
						return Err("Unicode surrogate pair escape sequence missing low surrogate in string literal.".to_owned());
					}
					let low = hex4(&mut chars)?;
					// `utf16.DecodeRune`
					code = if code < 0xdc00 && (0xdc00..0xe000).contains(&low) {
						0x10000 + ((code - 0xd800) << 10) + (low - 0xdc00)
					} else {
						0xfffd
					};
				}
				char::from_u32(code).unwrap_or('\u{fffd}')
			}
			other => return Err(format!("Unknown escape sequence in string literal: \\{other}")),
		});
	}
	Ok(out)
}

fn hex4(chars: &mut std::str::Chars) -> Result<u32, String> {
	let digits: String = chars.by_ref().take(4).collect();
	if digits.len() != 4 {
		return Err("Truncated unicode escape sequence in string literal.".to_owned());
	}
	u32::from_str_radix(&digits, 16)
		.map_err(|_| format!("Unicode escape sequence was malformed: {digits}"))
}

/// `StringEscape`.
pub fn escape(s: &str, single: bool) -> String {
	let mut out = String::with_capacity(s.len());
	for c in s.chars() {
		match c {
			'"' if !single => out.push_str("\\\""),
			'\'' if single => out.push_str("\\'"),
			'\\' => out.push_str("\\\\"),
			'\u{8}' => out.push_str("\\b"),
			'\u{c}' => out.push_str("\\f"),
			'\n' => out.push_str("\\n"),
			'\r' => out.push_str("\\r"),
			'\t' => out.push_str("\\t"),
			'\0' => out.push_str("\\u0000"),
			c if c < '\u{20}' || ('\u{7f}'..='\u{9f}').contains(&c) => {
				write!(out, "\\u{:04x}", c as u32).expect("writing to a String");
			}
			c => out.push(c),
		}
	}
	out
}

/// `IsValidIdentifier`: an identifier that is not a keyword.
pub fn is_valid_identifier(s: &str) -> bool {
	let mut chars = s.chars();
	chars
		.next()
		.is_some_and(|c| c == '_' || c.is_ascii_alphabetic())
		&& chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
		&& !matches!(
			s,
			"assert"
				| "else"
				| "error"
				| "false"
				| "for"
				| "function"
				| "if"
				| "import"
				| "importstr"
				| "importbin"
				| "in"
				| "local"
				| "null"
				| "tailstrict"
				| "then"
				| "self"
				| "super"
				| "true"
		)
}

/// The value of a `|||` text block, as go-jsonnet's lexer computes it: each
/// line with the block's indentation removed, and the final newline dropped
/// for `|||-`.
pub fn block_value(text: &str) -> Option<String> {
	let mut rest = text.strip_prefix("|||")?;
	let chomp = rest.starts_with('-');
	if chomp {
		rest = &rest[1..];
	}
	rest = rest.trim_start_matches([' ', '\t', '\r']);
	rest = rest.strip_prefix('\n')?;

	let mut value = String::new();
	let blank_lines = rest.len() - rest.trim_start_matches('\n').len();
	value.push_str(&rest[..blank_lines]);
	rest = &rest[blank_lines..];
	let indent_len = rest.len() - rest.trim_start_matches([' ', '\t']).len();
	if indent_len == 0 {
		return None;
	}
	let indent = &rest[..indent_len];
	loop {
		rest = &rest[indent_len..];
		let line_end = rest.find('\n')?;
		value.push_str(&rest[..=line_end]);
		rest = &rest[line_end + 1..];
		let blank_lines = rest.len() - rest.trim_start_matches('\n').len();
		value.push_str(&rest[..blank_lines]);
		rest = &rest[blank_lines..];
		if !rest.starts_with(indent) {
			rest = rest.trim_start_matches([' ', '\t']);
			rest.strip_prefix("|||")?;
			if chomp {
				value.pop();
			}
			return Some(value);
		}
	}
}
