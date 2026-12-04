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
use rtk_jsonnet::jpath::JPath;
use rtk_jsonnet_fmt::Quirks;
use rtk_spec::canonical::{FmtQuirks, Rc};

use self::glob::Exclude;

mod glob;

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
