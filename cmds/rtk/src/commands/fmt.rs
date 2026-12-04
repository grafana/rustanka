//! Fmt command handler.
//!
//! Mirrors `tk fmt`: the same file discovery, the same messages on the same
//! streams and the same exit codes. Formatting itself is `rtk-jsonnet-fmt`,
//! which reproduces go-jsonnet's formatter.

use std::{
	borrow::Cow,
	collections::HashMap,
	fs,
	io::{Read, Write},
	path::{Path, PathBuf},
};

use anyhow::{anyhow, Context, Result};
use clap::{builder::PossibleValuesParser, builder::TypedValueParser as _, Args};
use regex::{Regex, RegexBuilder};
use rtk_jsonnet::jpath::JPath;
use rtk_jsonnet_fmt::Quirks;
use rtk_spec::canonical::{FmtQuirks, Rc};

/// Exit code when `--test` finds files that are not formatted, as tk's
/// `ExitStatusDiff`.
pub const EXIT_CODE_NOT_FORMATTED: i32 = 16;

#[derive(Args)]
pub struct FmtArgs {
	/// Files or directories to format, or `-` for stdin
	#[arg(required = true)]
	pub paths: Vec<String>,

	/// Globs to exclude
	#[arg(short = 'e', long, value_delimiter = ',', allow_hyphen_values = true, default_values_t = vec!["**/.*".to_string(), ".*".to_string(), "**/vendor/**".to_string(), "vendor/**".to_string()])]
	pub exclude: Vec<String>,

	/// Print formatted contents to stdout instead of writing to disk
	#[arg(long)]
	pub stdout: bool,

	/// Exit with non-zero when changes would be made
	#[arg(short = 't', long)]
	pub test: bool,

	/// Print each checked file
	#[arg(short = 'v', long)]
	pub verbose: bool,

	/// Whose reading of Jsonnet to follow where go-jsonnet and jrsonnet
	/// disagree, overriding each project's `spec.fmt.quirks` [default: go]
	#[arg(long, value_parser = PossibleValuesParser::new(Quirks::NAMES).map(|s| s.parse::<Quirks>().expect("a possible value")))]
	pub quirks: Option<Quirks>,
}

/// Run the fmt command, returning the exit code.
pub fn run<W: Write>(args: FmtArgs, mut writer: W) -> Result<i32> {
	let mut quirks = ProjectQuirks::new(args.quirks);
	if args.paths == ["-"] {
		let quirks = quirks.for_directory(Path::new("."))?;
		return format_stdin(args.test, quirks, writer);
	}

	let excludes = args
		.exclude
		.iter()
		.map(|e| Exclude::compile(e))
		.collect::<Result<Vec<_>>>()?;
	let mut paths = Vec::new();
	for target in &args.paths {
		paths.extend(find_files(target, &excludes).context("finding Jsonnet files")?);
	}

	let mut changed = Vec::new();
	for path in &paths {
		let content = fs::read_to_string(path).with_context(|| format!("reading {path}"))?;
		let quirks = quirks.for_file(Path::new(path))?;
		let formatted = format(path, &content, quirks)?;
		let is_changed = content != formatted;
		if args.verbose {
			writeln!(writer, "{} {path}", if is_changed { "fmt" } else { "ok " })?;
		}
		if args.test {
		} else if args.stdout {
			write!(writer, "// {path}\n{formatted}")?;
			writer.flush()?;
			eprintln!();
		} else if is_changed {
			// tk rewrites every file; only a changed one is worth touching.
			fs::write(path, &formatted).with_context(|| format!("writing {path}"))?;
		}
		if is_changed {
			changed.push(path);
		}
	}
	writer.flush()?;

	if args.verbose {
		eprintln!();
	}
	if args.test && !changed.is_empty() {
		eprintln!("The following files are not properly formatted:");
		for path in changed {
			eprintln!("{path}");
		}
		return Ok(EXIT_CODE_NOT_FORMATTED);
	}
	if changed.is_empty() {
		eprintln!("All discovered files are already formatted. No changes were made");
	} else {
		eprintln!("Formatted {} files", changed.len());
	}
	Ok(0)
}

fn format_stdin<W: Write>(test: bool, quirks: Quirks, mut writer: W) -> Result<i32> {
	let mut content = String::new();
	std::io::stdin().read_to_string(&mut content)?;
	let formatted = format("<stdin>", &content, quirks)?;
	write!(writer, "{formatted}")?;
	writer.flush()?;
	Ok(if test && content != formatted {
		EXIT_CODE_NOT_FORMATTED
	} else {
		0
	})
}

fn format(name: &str, content: &str, quirks: Quirks) -> Result<String> {
	rtk_jsonnet_fmt::format(content, quirks).map_err(|e| anyhow!("{}", e.display(name, content)))
}

/// The quirks each file is formatted with: the command line's if it named
/// any, otherwise those of the `tkrc.yaml` of the project the file belongs to.
/// tk reads no `tkrc.yaml`, so a file in no project, or in one without one, is
/// formatted as tk would.
struct ProjectQuirks {
	requested: Option<Quirks>,
	by_directory: HashMap<PathBuf, Quirks>,
	by_rc: HashMap<PathBuf, Quirks>,
}

impl ProjectQuirks {
	fn new(requested: Option<Quirks>) -> Self {
		Self {
			requested,
			by_directory: HashMap::new(),
			by_rc: HashMap::new(),
		}
	}

	fn for_file(&mut self, path: &Path) -> Result<Quirks> {
		match path.parent() {
			Some(parent) if !parent.as_os_str().is_empty() => self.for_directory(parent),
			_ => self.for_directory(Path::new(".")),
		}
	}

	fn for_directory(&mut self, directory: &Path) -> Result<Quirks> {
		if let Some(requested) = self.requested {
			return Ok(requested);
		}
		if let Some(&quirks) = self.by_directory.get(directory) {
			return Ok(quirks);
		}
		let quirks = match JPath::project_rc(directory)
			.with_context(|| format!("finding the project of {}", directory.display()))?
		{
			Some(rc) => self.for_rc(rc)?,
			None => Quirks::default(),
		};
		self.by_directory.insert(directory.to_owned(), quirks);
		Ok(quirks)
	}

	fn for_rc(&mut self, rc: PathBuf) -> Result<Quirks> {
		if let Some(&quirks) = self.by_rc.get(&rc) {
			return Ok(quirks);
		}
		let spec = Rc::load(&rc)
			.with_context(|| format!("reading {}", rc.display()))?
			.spec;
		let quirks = match spec.fmt.and_then(|fmt| fmt.quirks) {
			None | Some(FmtQuirks::Go) => Quirks::Go,
			Some(FmtQuirks::Jrsonnet) => Quirks::Jrsonnet,
		};
		self.by_rc.insert(rc, quirks);
		Ok(quirks)
	}
}

/// tk's `jsonnet.FindFiles`: a file is taken as named, whatever it is called;
/// a directory is walked in lexical order for `.jsonnet` and `.libsonnet`
/// files whose path no exclude matches.
fn find_files(target: &str, excludes: &[Exclude]) -> Result<Vec<String>> {
	let metadata = fs::metadata(target).with_context(|| format!("stat {target}"))?;
	if metadata.is_file() {
		return Ok(vec![target.to_owned()]);
	}
	let root = fs::symlink_metadata(target).with_context(|| format!("lstat {target}"))?;
	let mut walk = Walk {
		excludes,
		files: Vec::new(),
	};
	if root.is_dir() {
		walk.directory(target, &clean(target))?;
	} else {
		// A symlink to a directory is not followed, even here.
		walk.file(Cow::Borrowed(target));
	}
	Ok(walk.files)
}

/// Go's `filepath.WalkDir`, which reads the root as it is spelled and
/// everything below it through paths built with `filepath.Join`. That cleans
/// them lexically, so `link/../dir` lists `link`'s parent but descends into
/// `./dir`.
struct Walk<'a> {
	excludes: &'a [Exclude<'a>],
	files: Vec<String>,
}

impl Walk<'_> {
	/// Reads `directory`, whose entries are spelled below `clean`, its
	/// cleaned path.
	fn directory(&mut self, directory: &str, clean: &str) -> Result<()> {
		let mut entries = fs::read_dir(directory)
			.and_then(|entries| entries.collect::<Result<Vec<_>, _>>())
			.with_context(|| format!("open {directory}"))?;
		entries.sort_by_key(fs::DirEntry::file_name);
		for entry in entries {
			let name = entry.file_name();
			let name = name.to_string_lossy();
			let is_dir = entry
				.file_type()
				.with_context(|| format!("lstat {clean}/{name}"))?
				.is_dir();
			if !is_dir && !is_jsonnet(&name) {
				continue;
			}
			// `clean` and a name are clean when joined, but for `.` and `/`.
			let path = match clean {
				"." => name.into_owned(),
				"/" => format!("/{name}"),
				_ => format!("{clean}/{name}"),
			};
			if is_dir {
				self.directory(&path, &path)?;
			} else {
				self.file(Cow::Owned(path));
			}
		}
		Ok(())
	}

	fn file(&mut self, path: Cow<'_, str>) {
		let name = path.rsplit('/').next().unwrap_or(&path);
		if is_jsonnet(name) && !self.excludes.iter().any(|e| e.matches(&path)) {
			self.files.push(path.into_owned());
		}
	}
}

/// `filepath.Ext` is `.jsonnet` or `.libsonnet`.
fn is_jsonnet(name: &str) -> bool {
	matches!(
		name.rfind('.').map(|i| &name[i..]),
		Some(".jsonnet" | ".libsonnet")
	)
}

/// Go's `filepath.Clean`, which is how `filepath.WalkDir` spells the paths it
/// visits below the root. A path that is already clean is returned as it is.
fn clean(path: &str) -> Cow<'_, str> {
	let rooted = path.starts_with('/');
	let segments = if rooted { &path[1..] } else { path };
	let mut parents = !rooted;
	let is_clean = path == "/"
		|| path == "."
		|| (!segments.is_empty()
			&& segments.split('/').all(|part| match part {
				"" | "." => false,
				".." => parents,
				_ => {
					parents = false;
					true
				}
			}));
	if is_clean {
		return Cow::Borrowed(path);
	}

	let mut parts: Vec<&str> = Vec::new();
	for part in path.split('/') {
		match part {
			"" | "." => {}
			".." if parts.last().is_some_and(|p| *p != "..") => {
				parts.pop();
			}
			".." if rooted => {}
			part => parts.push(part),
		}
	}
	let joined = parts.join("/");
	Cow::Owned(match (rooted, joined.is_empty()) {
		(true, _) => format!("/{joined}"),
		(false, true) => ".".to_owned(),
		(false, false) => joined,
	})
}

/// An exclusion glob, matched as `github.com/gobwas/glob` v0.2.3 matches one
/// compiled without separators: `*` and `**` both match anything at all, `/`
/// included.
///
/// The syntax is a port of gobwas's lexer and parser, quirks included, so the
/// same patterns are refused with the same messages:
///
/// - `\` escapes the next character, inside a class too; a trailing one is
///   dropped.
/// - A class is `[`, an optional `!` (`^` is a literal), then *either* one
///   range `a-z` *or* a list of characters in which `-` is a literal.
/// - An unclosed `{` is closed at the end of the pattern, and `}` and `,` are
///   literals outside braces.
/// - U+FFFD is refused, being what Go reads invalid UTF-8 as.
///
/// Of gobwas's matcher bugs, those a real exclude can run into are
/// reproduced:
///
/// - Text, a `*`, then text is checked as a prefix and a suffix that may
///   overlap, so `env/*/main.jsonnet` excludes `env/main.jsonnet`. So does
///   `{env/*/main.jsonnet}`, or an alternative of that shape, unless gobwas
///   factors out a part every alternative starts or ends with.
/// - A pattern holding an empty `{}` matches nothing, unless it is nothing
///   else or only empty groups come before a `*`, where the `{}` is treated as
///   matching the empty string.
///
/// The others are left alone: a lone `?` matching the empty string, byte and
/// character confusion in fixed-length patterns over non-ASCII text, merged
/// negated classes, the rest of what an empty `{}` does, and the patterns
/// gobwas panics on. A NUL cannot reach it from a command line.
enum Exclude<'a> {
	/// A pattern without wildcards, matched by equality.
	Literal(Cow<'a, str>),
	/// gobwas's `PrefixSuffix`.
	PrefixSuffix(Cow<'a, str>, Cow<'a, str>),
	/// A pattern that is all one `{…}`, its alternatives compiled on their own.
	AnyOf(Vec<Self>),
	/// What gobwas makes of an empty `{}` next to anything else.
	Nothing,
	Pattern(Regex),
}

impl<'a> Exclude<'a> {
	fn compile(pattern: &'a str) -> Result<Self> {
		if pattern.contains(['{', '\u{FFFD}']) {
			return Self::compile_braces(pattern);
		}
		Self::compile_simple(pattern)
	}

	/// A pattern with braces, which gobwas compiles alternative by
	/// alternative where it can.
	fn compile_braces(pattern: &'a str) -> Result<Self> {
		// Refuse what gobwas refuses before working out what it would match.
		let regex = Glob::new(pattern)
			.into_regex()
			.map_err(|e| anyhow!("{e}"))?;
		let whole = Glob::groups(pattern)
			.next()
			.is_some_and(|(start, end, _)| start == 0 && end == pattern.len());
		if !whole && Glob::matches_nothing(pattern) {
			return Ok(Self::Nothing);
		}
		if whole {
			let alternatives = Glob::alternatives(pattern);
			if let [alternative] = &alternatives[..] {
				return Self::compile(alternative);
			}
			if Glob::compiled_apart(&alternatives) {
				return alternatives
					.into_iter()
					.map(Self::compile)
					.collect::<Result<_>>()
					.map(Self::AnyOf);
			}
		}
		Self::regex(&regex, pattern)
	}

	fn compile_simple(pattern: &'a str) -> Result<Self> {
		match Glob::stars(pattern) {
			Some(None) => return Ok(Self::Literal(Glob::unescape(pattern))),
			Some(Some((start, end))) => {
				let prefix = Glob::unescape(&pattern[..start]);
				let suffix = Glob::unescape(&pattern[end..]);
				if !prefix.is_empty() && !suffix.is_empty() {
					return Ok(Self::PrefixSuffix(prefix, suffix));
				}
			}
			None => {}
		}
		let regex = Glob::new(pattern)
			.into_regex()
			.map_err(|e| anyhow!("{e}"))?;
		Self::regex(&regex, pattern)
	}

	fn regex(regex: &str, pattern: &str) -> Result<Self> {
		// gobwas nests braces as deeply as it is asked to.
		let regex = RegexBuilder::new(regex)
			.nest_limit(NEST_LIMIT)
			.build()
			.with_context(|| format!("compiling glob {pattern:?}"))?;
		Ok(Self::Pattern(regex))
	}

	fn matches(&self, path: &str) -> bool {
		match self {
			Self::Literal(literal) => literal == path,
			Self::PrefixSuffix(prefix, suffix) => {
				path.starts_with(&**prefix) && path.ends_with(&**suffix)
			}
			Self::AnyOf(alternatives) => alternatives.iter().any(|a| a.matches(path)),
			Self::Nothing => false,
			Self::Pattern(regex) => regex.is_match(path),
		}
	}
}

/// How deeply an exclude's braces may nest.
const NEST_LIMIT: u32 = 4096;

/// gobwas's lexer, emitting a regular expression as it goes rather than
/// tokens, since nothing it accepts needs looking back at.
struct Glob<'a> {
	chars: std::iter::Peekable<std::str::Chars<'a>>,
	regex: String,
	/// How many `{` are open.
	terms: usize,
}

impl<'a> Glob<'a> {
	fn new(pattern: &'a str) -> Self {
		Self {
			chars: pattern.chars().peekable(),
			regex: String::with_capacity(pattern.len() * 2 + 8),
			terms: 0,
		}
	}

	/// For a pattern whose only wildcards are `*`: where its one run of them
	/// is, if it has exactly one. `None` for any other pattern.
	fn stars(pattern: &str) -> Option<Option<(usize, usize)>> {
		let mut run = None;
		let mut escaped = false;
		for (i, c) in pattern.char_indices() {
			if escaped {
				escaped = false;
				continue;
			}
			match (c, run) {
				('\\', _) => escaped = true,
				('?' | '[' | '{', _) => return None,
				('*', None) => run = Some((i, i + 1)),
				('*', Some((start, end))) if end == i => run = Some((start, i + 1)),
				('*', Some(_)) => return None,
				_ => {}
			}
		}
		Some(run)
	}

	/// The `{`, `,` and `}` that give a pattern its shape: their offsets, and
	/// how many braces are open around each. Escapes and classes are skipped
	/// as gobwas's lexer skips them.
	fn structure(pattern: &str) -> impl Iterator<Item = (usize, char, usize)> + '_ {
		let mut chars = pattern.char_indices().peekable();
		let mut depth = 0;
		std::iter::from_fn(move || {
			while let Some((i, c)) = chars.next() {
				match c {
					'\\' => {
						chars.next();
					}
					'[' => {
						chars.next_if(|&(_, c)| c == '!');
						let first = chars.next().map(|(_, c)| c);
						if chars.next_if(|&(_, c)| c == '-').is_some() {
							chars.next();
							chars.next();
							continue;
						}
						let mut c = first;
						while let Some(class) = c {
							match class {
								']' => break,
								'\\' => {
									chars.next();
								}
								_ => {}
							}
							c = chars.next().map(|(_, c)| c);
						}
					}
					'{' => {
						depth += 1;
						return Some((i, c, depth));
					}
					',' if depth > 0 => return Some((i, c, depth)),
					'}' if depth > 0 => {
						depth -= 1;
						return Some((i, c, depth + 1));
					}
					_ => {}
				}
			}
			None
		})
	}

	/// The outermost `{…}` of a pattern: where each starts and ends, `}`
	/// included unless it is left for the end of the pattern to close, and
	/// whether it holds nothing but empty alternatives.
	fn groups(pattern: &str) -> impl Iterator<Item = (usize, usize, bool)> + '_ {
		let mut structure = Self::structure(pattern);
		std::iter::from_fn(move || {
			let (start, ..) = structure.find(|&(_, c, depth)| c == '{' && depth == 1)?;
			let end = structure
				.find(|&(_, c, depth)| c == '}' && depth == 1)
				.map_or(pattern.len(), |(close, ..)| close + 1);
			let inner = pattern[start + 1..end]
				.strip_suffix('}')
				.unwrap_or(&pattern[start + 1..end]);
			Some((start, end, inner.chars().all(|c| c == ',')))
		})
	}

	/// Whether an empty `{}` leaves gobwas matching nothing, which it does
	/// wherever one appears, unless only empty groups come before a `*`.
	fn matches_nothing(pattern: &str) -> bool {
		let mut leading = 0;
		for (start, end, empty) in Self::groups(pattern) {
			if !empty {
				continue;
			}
			if start != leading {
				return true;
			}
			leading = end;
		}
		leading > 0 && !pattern[leading..].starts_with('*')
	}

	/// The alternatives of a pattern that is one `{…}`.
	fn alternatives(pattern: &str) -> Vec<&str> {
		let mut alternatives = Vec::new();
		let mut start = 1;
		let mut closed = false;
		for (i, c, depth) in Self::structure(pattern) {
			if depth == 1 && c != '{' {
				alternatives.push(&pattern[start..i]);
				start = i + 1;
				closed = c == '}';
			}
		}
		if !closed {
			alternatives.push(&pattern[start..]);
		}
		alternatives
	}

	/// Whether gobwas compiles `alternatives` one by one: it does unless every
	/// one starts, or every one ends, with the same part, which it factors out
	/// instead. Only alternatives of literal text and one run of `*` are
	/// worked out; anything else is left to the regular expression.
	fn compiled_apart(alternatives: &[&str]) -> bool {
		let mut firsts = Vec::with_capacity(alternatives.len());
		let mut lasts = Vec::with_capacity(alternatives.len());
		for &alternative in alternatives {
			let (first, last) = match Self::stars(alternative) {
				None => return false,
				Some(_) if alternative.is_empty() => return true,
				Some(None) => (alternative, alternative),
				Some(Some((start, end))) => (
					if start == 0 {
						&alternative[..end]
					} else {
						&alternative[..start]
					},
					if end == alternative.len() {
						&alternative[start..]
					} else {
						&alternative[end..]
					},
				),
			};
			firsts.push(Self::unescape(first));
			lasts.push(Self::unescape(last));
		}
		let shared = |parts: &[Cow<'_, str>]| parts.iter().all(|p| *p == parts[0]);
		!shared(&firsts) && !shared(&lasts)
	}

	/// A pattern without wildcards: escapes dropped, and borrowed when there
	/// are none.
	fn unescape(pattern: &str) -> Cow<'_, str> {
		if !pattern.contains('\\') {
			return Cow::Borrowed(pattern);
		}
		let mut literal = String::with_capacity(pattern.len());
		let mut chars = pattern.chars();
		while let Some(c) = chars.next() {
			match c {
				'\\' => literal.extend(chars.next()),
				c => literal.push(c),
			}
		}
		Cow::Owned(literal)
	}

	fn into_regex(mut self) -> Result<String, String> {
		self.regex.push_str("(?s)^");
		while let Some(c) = self.chars.next() {
			match c {
				'{' => {
					self.terms += 1;
					self.regex.push_str("(?:");
				}
				',' if self.terms > 0 => self.regex.push('|'),
				'}' if self.terms > 0 => {
					self.terms -= 1;
					self.regex.push(')');
				}
				'[' => self.class()?,
				'?' => self.regex.push('.'),
				'*' => {
					// `**` is `*` without separators.
					self.chars.next_if_eq(&'*');
					self.regex.push_str(".*");
				}
				'\u{FFFD}' => return Err("could not read rune".to_owned()),
				'\\' => match self.chars.next() {
					Some('\u{FFFD}') => return Err("could not read rune".to_owned()),
					Some(c) => self.push_literal(c),
					None => {}
				},
				c => self.push_literal(c),
			}
		}
		for _ in 0..self.terms {
			self.regex.push(')');
		}
		self.regex.push('$');
		Ok(self.regex)
	}

	/// After a `[`: gobwas's `fetchRange` and the parser's checks on what it
	/// produced.
	fn class(&mut self) -> Result<(), String> {
		const END: &str = "unexpected end of input";
		self.regex.push('[');
		if self.chars.next_if_eq(&'!').is_some() {
			self.regex.push('^');
		}
		// Inside a class, an unreadable rune ends the input.
		let first = self.chars.next().filter(|&c| c != '\u{FFFD}').ok_or(END)?;
		if self.chars.next_if_eq(&'-').is_some() {
			// A range takes its bounds as written, escapes and all.
			let hi = self.chars.next().filter(|&c| c != '\u{FFFD}').ok_or(END)?;
			match self.chars.next().filter(|&c| c != '\u{FFFD}') {
				None => return Err(END.to_owned()),
				Some(']') => {}
				Some(_) => return Err("expected close range character".to_owned()),
			}
			if hi < first {
				return Err(format!(
					"hi character '{hi}' should be greater than lo '{first}'"
				));
			}
			self.push_literal(first);
			self.regex.push('-');
			self.push_literal(hi);
			self.regex.push(']');
			return Ok(());
		}

		let mut c = Some(first);
		let mut empty = true;
		loop {
			match c {
				None => return Err(END.to_owned()),
				Some(']') => break,
				Some('\\') => {
					// An escaped end of input ends the list without closing it.
					let escaped = self.chars.next().filter(|&c| c != '\u{FFFD}').ok_or(END)?;
					self.push_literal(escaped);
				}
				Some(c) => self.push_literal(c),
			}
			empty = false;
			c = self.chars.next().filter(|&c| c != '\u{FFFD}');
		}
		if empty {
			return Err("could not parse range".to_owned());
		}
		self.regex.push(']');
		Ok(())
	}

	/// `c` as itself, in a class or out of one. Any ASCII punctuation may be
	/// escaped, which also keeps `&&`, `--` and `~~` from meaning set
	/// operations inside a class.
	fn push_literal(&mut self, c: char) {
		if c.is_ascii_punctuation() && !matches!(c, '<' | '>') {
			self.regex.push('\\');
		}
		self.regex.push(c);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	mod edge_cases;

	#[test]
	fn default_excludes_match_like_gobwas() {
		let excludes: Vec<_> = ["**/.*", ".*", "**/vendor/**", "vendor/**"]
			.iter()
			.map(|e| Exclude::compile(e).unwrap())
			.collect();
		let excluded = |p: &str| excludes.iter().any(|e| e.matches(p));
		assert!(excluded(".hidden/main.jsonnet"));
		assert!(excluded("env/.hidden.jsonnet"));
		assert!(excluded("vendor/lib/a.libsonnet"));
		assert!(excluded("env/vendor/a.libsonnet"));
		// Without separators, `*` crosses directories.
		assert!(excluded("a/b/.c/d.jsonnet"));
		assert!(!excluded("env/main.jsonnet"));
		assert!(!excluded("vendored/a.libsonnet"));
	}

	/// Each expectation is what gobwas v0.2.3 answers.
	#[rstest::rstest]
	#[case::alternatives("{a,b}/*.jsonnet", "b/x/y.jsonnet", true)]
	#[case::negated_list("[!a]?.libsonnet", "bc.libsonnet", true)]
	#[case::negated_list_excludes("[!a]?.libsonnet", "ac.libsonnet", false)]
	#[case::range("[a-c]", "b", true)]
	#[case::caret_is_literal("[^^]", "^", true)]
	#[case::caret_does_not_negate("[^a]", "b", false)]
	#[case::dash_in_list_is_literal("d[ab-c]", "d-", true)]
	#[case::escaped_close("[\\]]", "]", true)]
	#[case::close_as_range_low("[]-a]", "_", true)]
	#[case::escaped_star(r"\*", "*", true)]
	#[case::escaped_star_is_literal(r"\*", "a", false)]
	#[case::unclosed_brace("d{a", "da", true)]
	#[case::unclosed_brace_alternative("d{a,b", "db", true)]
	#[case::stray_close_brace("da}", "da}", true)]
	#[case::comma_outside_braces("a,b", "a,b", true)]
	#[case::trailing_backslash_dropped("*\\", "anything", true)]
	#[case::empty_group_alone("{}", "", true)]
	#[case::empty_group_beside_text("{}a", "a", false)]
	#[case::empty_group_inside_text("env/a{}.jsonnet", "env/a.jsonnet", false)]
	#[case::empty_group_after_star("a*{}", "ab", false)]
	#[case::empty_group_before_star("{}*", "a", true)]
	#[case::empty_alternatives_before_star("{,}*a", "ba", true)]
	#[case::empty_pattern("", "", true)]
	#[case::empty_pattern_needs_empty("", "a", false)]
	#[case::double_star_is_star("a**b", "a/x/b", true)]
	#[case::question_is_a_character("?", "é", true)]
	#[case::prefix_and_suffix_overlap("env/*/main.jsonnet", "env/main.jsonnet", true)]
	#[case::prefix_and_suffix_overlap_completely("a**a", "a", true)]
	#[case::prefix_and_suffix_need_both("ab*ba", "ab", false)]
	#[case::escaped_star_in_suffix(r"a*\*", "a*", true)]
	#[case::two_stars_do_not_overlap("a*a*a", "aa", false)]
	#[case::overlap_in_a_group("{env/*/main.jsonnet}", "env/main.jsonnet", true)]
	#[case::overlap_in_an_alternative("{env/*/main.jsonnet,b}", "env/main.jsonnet", true)]
	#[case::shared_prefix_factored_out("{env/*/main.jsonnet,env/*/x}", "env/main.jsonnet", false)]
	fn globs_match_like_gobwas(#[case] pattern: &str, #[case] path: &str, #[case] matches: bool) {
		let glob = Exclude::compile(pattern).unwrap();
		assert_eq!(glob.matches(path), matches, "{pattern:?} against {path:?}");
	}

	/// Each message is gobwas v0.2.3's.
	#[rstest::rstest]
	#[case::range_then_list("[a-cx]", "expected close range character")]
	#[case::unfinished_range("[a-]", "unexpected end of input")]
	#[case::dashes("[--]", "unexpected end of input")]
	#[case::unclosed_class("[abc", "unexpected end of input")]
	#[case::escaped_end("[a\\", "unexpected end of input")]
	#[case::empty_class("[]", "could not parse range")]
	#[case::empty_negated_class("[!]", "could not parse range")]
	#[case::backwards_range("[z-a]", "hi character 'a' should be greater than lo 'z'")]
	#[case::replacement_character("a\u{FFFD}", "could not read rune")]
	#[case::escaped_replacement_character("a\\\u{FFFD}", "could not read rune")]
	#[case::replacement_character_in_class("[\u{FFFD}]", "unexpected end of input")]
	fn globs_are_refused_like_gobwas(#[case] pattern: &str, #[case] message: &str) {
		let error = Exclude::compile(pattern).err().expect("refused");
		assert_eq!(error.to_string(), message, "{pattern:?}");
	}

	#[test]
	fn deeply_nested_groups_compile() {
		let pattern = format!("{}a.jsonnet{}", "{".repeat(250), "}".repeat(250));
		assert!(Exclude::compile(&pattern).unwrap().matches("a.jsonnet"));
	}

	#[test]
	fn excludes_may_start_with_a_hyphen() {
		#[derive(clap::Parser)]
		struct Command {
			#[command(flatten)]
			fmt: FmtArgs,
		}
		let command = <Command as clap::Parser>::try_parse_from(["fmt", "-e", "-*", "."]).unwrap();
		assert_eq!(command.fmt.exclude, ["-*"]);
	}

	#[test]
	fn literals_are_borrowed_unless_escaped() {
		assert!(matches!(
			Exclude::compile("a/b.jsonnet").unwrap(),
			Exclude::Literal(Cow::Borrowed("a/b.jsonnet"))
		));
		assert!(matches!(
			Exclude::compile(r"a\,b").unwrap(),
			Exclude::Literal(Cow::Owned(literal)) if literal == "a,b"
		));
	}

	#[test]
	fn walked_paths_are_cleaned_like_go() {
		assert_eq!(clean("./a/b.jsonnet"), "a/b.jsonnet");
		assert_eq!(clean("a//b/../c.jsonnet"), "a/c.jsonnet");
		assert_eq!(clean("../x/./y"), "../x/y");
		assert_eq!(clean("/../a"), "/a");
		assert_eq!(clean("a/"), "a");
		assert_eq!(clean(""), ".");
		for clean_already in [".", "/", "a/b", "../../a", "/a/b"] {
			assert!(
				matches!(clean(clean_already), Cow::Borrowed(p) if p == clean_already),
				"{clean_already:?}"
			);
		}
	}
}
