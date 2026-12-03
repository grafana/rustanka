//! Fmt command handler.
//!
//! Mirrors `tk fmt`: the same file discovery, the same messages on the same
//! streams and the same exit codes. Formatting itself is `rtk-jsonnet-fmt`,
//! which reproduces go-jsonnet's formatter.

use std::{
	fs,
	io::{Read, Write},
};

use anyhow::{anyhow, bail, Context, Result};
use clap::Args;
use regex::Regex;
use walkdir::WalkDir;

/// Exit code when `--test` finds files that are not formatted, as tk's
/// `ExitStatusDiff`.
pub const EXIT_CODE_NOT_FORMATTED: i32 = 16;

#[derive(Args)]
pub struct FmtArgs {
	/// Files or directories to format, or `-` for stdin
	#[arg(required = true)]
	pub paths: Vec<String>,

	/// Globs to exclude
	#[arg(short = 'e', long, value_delimiter = ',', default_values_t = vec!["**/.*".to_string(), ".*".to_string(), "**/vendor/**".to_string(), "vendor/**".to_string()])]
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
}

/// Run the fmt command, returning the exit code.
pub fn run<W: Write>(args: FmtArgs, mut writer: W) -> Result<i32> {
	if args.paths == ["-"] {
		return format_stdin(args.test, writer);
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
		let formatted = format(path, &content)?;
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

fn format_stdin<W: Write>(test: bool, mut writer: W) -> Result<i32> {
	let mut content = String::new();
	std::io::stdin().read_to_string(&mut content)?;
	let formatted = format("<stdin>", &content)?;
	write!(writer, "{formatted}")?;
	writer.flush()?;
	Ok(if test && content != formatted {
		EXIT_CODE_NOT_FORMATTED
	} else {
		0
	})
}

fn format(name: &str, content: &str) -> Result<String> {
	rtk_jsonnet_fmt::format(content).map_err(|e| anyhow!("{}", e.display(name, content)))
}

/// tk's `jsonnet.FindFiles`: a file is taken as named, whatever it is called;
/// a directory is walked in lexical order for `.jsonnet` and `.libsonnet`
/// files whose path no exclude matches.
fn find_files(target: &str, excludes: &[Exclude]) -> Result<Vec<String>> {
	let metadata = fs::metadata(target).with_context(|| format!("stat {target}"))?;
	if metadata.is_file() {
		return Ok(vec![target.to_owned()]);
	}

	let mut files = Vec::new();
	for entry in WalkDir::new(target).sort_by_file_name() {
		let entry = entry?;
		if entry.file_type().is_dir() {
			continue;
		}
		let relative = entry
			.path()
			.strip_prefix(target)
			.unwrap_or(entry.path())
			.to_string_lossy();
		let path = clean(&format!("{target}/{relative}"));
		if excludes.iter().any(|e| e.matches(&path)) {
			continue;
		}
		let name = path.rsplit('/').next().unwrap_or(&path);
		if matches!(
			name.rfind('.').map(|i| &name[i..]),
			Some(".jsonnet" | ".libsonnet")
		) {
			files.push(path);
		}
	}
	Ok(files)
}

/// Go's `filepath.Clean`, which is how `filepath.WalkDir` spells the paths it
/// visits below the root.
fn clean(path: &str) -> String {
	let rooted = path.starts_with('/');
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
	match (rooted, joined.is_empty()) {
		(true, _) => format!("/{joined}"),
		(false, true) => ".".to_owned(),
		(false, false) => joined,
	}
}

/// An exclusion glob, matched as `github.com/gobwas/glob` matches one compiled
/// without separators: `*` and `**` both match anything at all, `/` included.
struct Exclude(Regex);

impl Exclude {
	fn compile(pattern: &str) -> Result<Self> {
		let mut regex = String::from("(?s)^");
		let mut chars = pattern.chars().peekable();
		let mut braces = 0;
		while let Some(c) = chars.next() {
			match c {
				'*' => regex.push_str(".*"),
				'?' => regex.push('.'),
				'\\' => {
					let escaped = chars
						.next()
						.ok_or_else(|| anyhow!("unexpected end of glob {pattern:?}"))?;
					regex.push_str(&regex::escape(&escaped.to_string()));
				}
				'[' => {
					regex.push('[');
					if chars.next_if_eq(&'!').is_some() {
						regex.push('^');
					}
					loop {
						match chars.next() {
							Some(']') => break,
							Some('-') => regex.push('-'),
							Some(c) => regex.push_str(&regex::escape(&c.to_string())),
							None => bail!("unclosed character class in glob {pattern:?}"),
						}
					}
					regex.push(']');
				}
				'{' => {
					braces += 1;
					regex.push_str("(?:");
				}
				'}' if braces > 0 => {
					braces -= 1;
					regex.push(')');
				}
				',' if braces > 0 => regex.push('|'),
				c => regex.push_str(&regex::escape(&c.to_string())),
			}
		}
		if braces > 0 {
			bail!("unclosed alternatives in glob {pattern:?}");
		}
		regex.push('$');
		Ok(Self(
			Regex::new(&regex).with_context(|| format!("compiling glob {pattern:?}"))?,
		))
	}

	fn matches(&self, path: &str) -> bool {
		self.0.is_match(path)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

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

	#[test]
	fn glob_syntax() {
		let glob = |p: &str| Exclude::compile(p).unwrap();
		assert!(glob("{a,b}/*.jsonnet").matches("b/x/y.jsonnet"));
		assert!(glob("[!a]?.libsonnet").matches("bc.libsonnet"));
		assert!(!glob("[!a]?.libsonnet").matches("ac.libsonnet"));
		assert!(glob("[a-c]").matches("b"));
		assert!(glob(r"\*").matches("*"));
		assert!(Exclude::compile("[abc").is_err());
		assert!(Exclude::compile("{a,b").is_err());
	}

	#[test]
	fn walked_paths_are_cleaned_like_go() {
		assert_eq!(clean("./a/b.jsonnet"), "a/b.jsonnet");
		assert_eq!(clean("a//b/../c.jsonnet"), "a/c.jsonnet");
		assert_eq!(clean("../x/./y"), "../x/y");
		assert_eq!(clean("/../a"), "/a");
		assert_eq!(clean("."), ".");
	}
}
