//! `rtk fmt` against `tk fmt`: the same arguments over copies of the same tree
//! must print the same thing, exit the same way and leave the same files.

use std::{
	collections::BTreeMap,
	fs,
	io::Write,
	path::Path,
	process::{Command, Stdio},
};

const TREE: &[(&str, &str)] = &[
	("ok.jsonnet", "{ a: 1 }\n"),
	(
		"env/main.jsonnet",
		"local b = import \"b.libsonnet\";\nlocal a = import \"a.libsonnet\";\n{a:1,\n\"b\":[1,2,\n3], # c\nc: a+{}}\n",
	),
	("env/lib.libsonnet", "{\n    x: 'y',\n}"),
	("env/vendor/v.libsonnet", "{x:1}"),
	("vendor/lib/l.libsonnet", "{x:1}"),
	(".hidden/h.jsonnet", "{x:1}"),
	(".top.jsonnet", "{x:1}"),
	("b/z.jsonnet", "[1,2]"),
	("b/data.json", "{\"x\":1}"),
	("b/named.txt", "{x:1}"),
];

fn snapshot(dir: &Path) -> BTreeMap<String, Vec<u8>> {
	walkdir::WalkDir::new(dir)
		.into_iter()
		.map(Result::unwrap)
		.filter(|e| e.file_type().is_file())
		.map(|e| {
			let name = e.path().strip_prefix(dir).unwrap().display().to_string();
			(name, fs::read(e.path()).unwrap())
		})
		.collect()
}

#[derive(Debug, PartialEq)]
struct Outcome {
	stdout: String,
	stderr: String,
	code: Option<i32>,
	tree: BTreeMap<String, Vec<u8>>,
}

fn run(binary: &str, args: &[&str], stdin: Option<&str>) -> Outcome {
	run_in(TREE, binary, args, stdin)
}

fn stage(tree: &[(&str, &str)]) -> tempfile::TempDir {
	let dir = tempfile::tempdir().unwrap();
	for (path, content) in tree {
		let path = dir.path().join(path);
		fs::create_dir_all(path.parent().unwrap()).unwrap();
		fs::write(path, content).unwrap();
	}
	dir
}

fn run_in(tree: &[(&str, &str)], binary: &str, args: &[&str], stdin: Option<&str>) -> Outcome {
	run_at(&stage(tree), binary, args, stdin)
}

fn run_at(dir: &tempfile::TempDir, binary: &str, args: &[&str], stdin: Option<&str>) -> Outcome {
	run_from(dir, "", binary, args, stdin)
}

/// As `run_at`, from `cwd` below the staged directory.
fn run_from(
	dir: &tempfile::TempDir,
	cwd: &str,
	binary: &str,
	args: &[&str],
	stdin: Option<&str>,
) -> Outcome {
	let mut child = Command::new(binary)
		.arg("fmt")
		.args(args)
		.current_dir(dir.path().join(cwd))
		.stdin(Stdio::piped())
		.stdout(Stdio::piped())
		.stderr(Stdio::piped())
		.spawn()
		.unwrap();
	child
		.stdin
		.take()
		.unwrap()
		.write_all(stdin.unwrap_or_default().as_bytes())
		.unwrap();
	let output = child.wait_with_output().unwrap();
	Outcome {
		stdout: String::from_utf8(output.stdout).unwrap(),
		stderr: String::from_utf8(output.stderr).unwrap(),
		code: output.status.code(),
		tree: snapshot(dir.path()),
	}
}

#[rstest::rstest]
#[case::directory(&["."])]
#[case::named_dir(&["env"])]
#[case::unclean_paths(&["./env/", "b//"])]
#[case::check(&["--test", "."])]
#[case::check_clean(&["-t", "ok.jsonnet"])]
#[case::stdout(&["--stdout", "."])]
#[case::verbose(&["-v", "."])]
#[case::test_and_stdout(&["--test", "--stdout", "env"])]
#[case::named_file_is_not_excluded(&["env/vendor/v.libsonnet", "b/named.txt"])]
#[case::exclude(&["-e", "env/**", "."])]
#[case::exclude_list(&["--exclude", "**/z.*,ok.*", "."])]
#[case::no_excludes(&["-e", "", "."])]
fn fmt_matches_tk(#[case] args: &[&str]) {
	let tk = run("tk", args, None);
	let rtk = run(env!("CARGO_BIN_EXE_rtk"), args, None);
	assert_eq!(tk, rtk, "rtk fmt {args:?}");
}

#[rstest::rstest]
#[case::formats(&["-"], "{a:1}")]
#[case::test_changed(&["-t", "-"], "{a:1}")]
#[case::test_clean(&["-t", "-"], "{ a: 1 }\n")]
fn fmt_stdin_matches_tk(#[case] args: &[&str], #[case] stdin: &str) {
	let tk = run("tk", args, Some(stdin));
	let rtk = run(env!("CARGO_BIN_EXE_rtk"), args, Some(stdin));
	assert_eq!(tk, rtk, "rtk fmt {args:?} < {stdin:?}");
}

/// The messages differ, being Go's and Rust's, but both fail without touching
/// a file.
#[rstest::rstest]
#[case::missing_path(&["missing"], None)]
#[case::parse_error(&["-"], Some("{a:"))]
#[case::duplicate_field(&["-"], Some("{a: 1, a: 2}"))]
fn fmt_fails_like_tk(#[case] args: &[&str], #[case] stdin: Option<&str>) {
	for binary in ["tk", env!("CARGO_BIN_EXE_rtk")] {
		let outcome = run(binary, args, stdin);
		assert_eq!(outcome.code, Some(1), "{binary} fmt {args:?}: {outcome:?}");
		assert_eq!(outcome.stdout, "", "{binary} fmt {args:?}");
		assert_eq!(outcome.tree.len(), TREE.len());
		for (path, content) in TREE {
			assert_eq!(
				outcome.tree[*path],
				content.as_bytes(),
				"{binary} changed {path}"
			);
		}
	}
}

/// Two projects, one asking for jrsonnet's quirks, and a file in neither. tk
/// reads nothing from a `tkrc.yaml`, so these are rtk's alone.
const PROJECTS: &[(&str, &str)] = &[
	("go/tkrc.yaml", "spec: {}\n"),
	("go/main.jsonnet", "[1_000, a==-1]"),
	(
		"jrsonnet/tkrc.yaml",
		"spec:\n  fmt:\n    quirks: jrsonnet\n",
	),
	("jrsonnet/env/main.jsonnet", "[1_000, a==-1]"),
	("loose.jsonnet", "[1_000]"),
];

#[test]
fn fmt_follows_each_projects_quirks() {
	let rtk = env!("CARGO_BIN_EXE_rtk");
	let outcome = run_in(PROJECTS, rtk, &["jrsonnet", "loose.jsonnet"], None);
	assert_eq!(outcome.code, Some(0), "{outcome:?}");
	assert_eq!(
		outcome.tree["jrsonnet/env/main.jsonnet"],
		b"[1_000, a == -1]\n"
	);
	assert_eq!(outcome.tree["loose.jsonnet"], b"[1000]\n");

	// go-jsonnet cannot parse `a==-1`, and a project without `spec.fmt` reads
	// the language as go-jsonnet does.
	let outcome = run_in(PROJECTS, rtk, &["go"], None);
	assert_eq!(outcome.code, Some(1), "{outcome:?}");
	assert!(outcome.stderr.contains("go/main.jsonnet"), "{outcome:?}");
}

/// Where the markers nest, each file takes its quirks from the `tkrc.yaml` the
/// engine loads for it: the nearest one, which also beats a `jsonnetfile.json`
/// nearer still.
const NESTED: &[(&str, &str)] = &[
	("tkrc.yaml", "spec:\n  fmt:\n    quirks: jrsonnet\n"),
	("main.jsonnet", "[1_000]"),
	("inner/tkrc.yaml", "spec: {}\n"),
	("inner/main.jsonnet", "[1_000]"),
	("vendored/jsonnetfile.json", "{}"),
	("vendored/main.jsonnet", "[1_000]"),
];

#[rstest::rstest]
#[case::outer_project("main.jsonnet", "tkrc.yaml", "[1_000]\n")]
#[case::nearest_tkrc_wins("inner/main.jsonnet", "inner/tkrc.yaml", "[1000]\n")]
#[case::tkrc_beats_a_nearer_jsonnetfile("vendored/main.jsonnet", "tkrc.yaml", "[1_000]\n")]
fn fmt_reads_the_tkrc_the_engine_loads(
	#[case] path: &str,
	#[case] rc: &str,
	#[case] expected: &str,
) {
	let staged = stage(NESTED);
	let jpath = rtk_jsonnet::jpath::JPath::resolve(staged.path().join(path)).unwrap();
	assert_eq!(
		jpath.rc,
		Some(staged.path().join(rc)),
		"the engine's tkrc.yaml"
	);

	let outcome = run_in(NESTED, env!("CARGO_BIN_EXE_rtk"), &["."], None);
	assert_eq!(outcome.code, Some(0), "{outcome:?}");
	assert_eq!(outcome.tree[path], expected.as_bytes());
}

#[rstest::rstest]
#[case::flag_beats_the_project(&["--quirks", "jrsonnet", "go"], "go/main.jsonnet", "[1_000, a == -1]\n")]
#[case::flag_without_a_project(&["--quirks", "jrsonnet", "loose.jsonnet"], "loose.jsonnet", "[1_000]\n")]
fn fmt_quirks_flag_overrides_tkrc(
	#[case] args: &[&str],
	#[case] path: &str,
	#[case] expected: &str,
) {
	let outcome = run_in(PROJECTS, env!("CARGO_BIN_EXE_rtk"), args, None);
	assert_eq!(outcome.code, Some(0), "{outcome:?}");
	assert_eq!(outcome.tree[path], expected.as_bytes());
}

#[test]
fn fmt_leaves_a_project_lexically() {
	let rtk = env!("CARGO_BIN_EXE_rtk");
	let outcome = run_in(PROJECTS, rtk, &["jrsonnet/../loose.jsonnet"], None);
	assert_eq!(outcome.code, Some(0), "{outcome:?}");
	assert_eq!(outcome.tree["loose.jsonnet"], b"[1000]\n");
}

/// `link` points at `real/inner`. tk reads a directory as it is spelled but
/// names what it finds lexically, so `link/..` lists `real` and then looks for
/// `b.libsonnet` beside `link`, and fails; and a symlink to a directory is not
/// followed at all unless it is spelled with a trailing slash. Failing, the
/// two only differ in how they word it.
#[cfg(unix)]
#[rstest::rstest]
#[case::symlinked_root(&["link"])]
#[case::symlinked_root_with_slash(&["link/"])]
#[case::parent_of_a_symlink(&["link/.."])]
#[case::through_a_symlink(&["link/../inner"])]
fn fmt_walks_symlinks_like_tk(#[case] args: &[&str]) {
	let tree = [
		("real/inner/a.jsonnet", "{a:1}"),
		("real/b.libsonnet", "{b:1}"),
		("inner/c.jsonnet", "{c:1}"),
	];
	let outcome = |binary| {
		let dir = stage(&tree);
		std::os::unix::fs::symlink("real/inner", dir.path().join("link")).unwrap();
		let mut outcome = run_at(&dir, binary, args, None);
		if outcome.code != Some(0) {
			assert!(
				outcome.stderr.to_lowercase().contains("no such file"),
				"{outcome:?}"
			);
			outcome.stderr.clear();
		}
		outcome
	};
	let tk = outcome("tk");
	let rtk = outcome(env!("CARGO_BIN_EXE_rtk"));
	assert_eq!(tk, rtk, "rtk fmt {args:?}");
}

#[test]
fn fmt_stdin_follows_the_working_directorys_project() {
	let tree = [("tkrc.yaml", "spec:\n  fmt:\n    quirks: jrsonnet\n")];
	let outcome = run_in(&tree, env!("CARGO_BIN_EXE_rtk"), &["-"], Some("[1_000]"));
	assert_eq!(outcome.code, Some(0), "{outcome:?}");
	assert_eq!(outcome.stdout, "[1_000]\n");
}

#[rstest::rstest]
#[case::unknown_quirks("spec:\n  fmt:\n    quirks: c++\n")]
#[case::not_yaml("spec: [\n")]
fn fmt_fails_on_a_malformed_tkrc(#[case] tkrc: &str) {
	let tree = [("tkrc.yaml", tkrc), ("main.jsonnet", "{a:1}")];
	let outcome = run_in(&tree, env!("CARGO_BIN_EXE_rtk"), &["main.jsonnet"], None);
	assert_eq!(outcome.code, Some(1), "{outcome:?}");
	assert!(outcome.stderr.contains("tkrc.yaml"), "{outcome:?}");
	assert_eq!(outcome.tree["main.jsonnet"], b"{a:1}");
}

const RTK: &str = env!("CARGO_BIN_EXE_rtk");

/// Both binaries over their own copy of `tree`, with `links` (name, target)
/// created as symlinks after staging, run from `cwd` below it.
#[cfg(unix)]
fn both_with_links(
	tree: &[(&str, &str)],
	links: &[(&str, &str)],
	cwd: &str,
	args: &[&str],
	stdin: Option<&str>,
) -> (Outcome, Outcome) {
	let outcome = |binary| {
		let dir = stage(tree);
		for (link, target) in links {
			std::os::unix::fs::symlink(target, dir.path().join(link)).unwrap();
		}
		run_from(&dir, cwd, binary, args, stdin)
	};
	(outcome("tk"), outcome(RTK))
}

/// Asserts both failed in the same way, but for how the failure is worded,
/// which is Go's in one and Rust's in the other.
fn assert_same_but_stderr(mut tk: Outcome, mut rtk: Outcome, what: &str) {
	assert!(
		!tk.stderr.is_empty() && !rtk.stderr.is_empty(),
		"{what}: {tk:?} {rtk:?}"
	);
	tk.stderr.clear();
	rtk.stderr.clear();
	assert_eq!(tk, rtk, "{what}");
}

/// A tree that exercises discovery: what a walk takes, what it skips, and what
/// it only takes when named.
const WALK: &[(&str, &str)] = &[
	("a/b/c/deep.jsonnet", "{a:1}"),
	("a/b/lib.libsonnet", "{b:1}"),
	("a/data.json", "{\"x\":1}"),
	("a/notes.txt", "{x:1}"),
	("a/upper.JSONNET", "{x:1}"),
	("a/backup.jsonnet.bak", "{x:1}"),
	("a/twice.libsonnet.jsonnet", "{x:1}"),
	("a/noext", "{x:1}"),
	("a/.jsonnet", "{x:1}"),
	("a/.dotted/d.jsonnet", "{x:1}"),
	("a/vendor/v.libsonnet", "{x:1}"),
	("a/vendored/v.libsonnet", "{x:1}"),
	(".git/g.jsonnet", "{x:1}"),
	("vendor/top.libsonnet", "{x:1}"),
	("z.jsonnet", "[ 1 ]\n"),
];

#[rstest::rstest]
#[case::everything(&["."])]
#[case::everything_verbosely(&["-v", "."])]
#[case::without_excludes(&["-e", "", "."])]
#[case::a_subdirectory(&["a/b"])]
#[case::dot_slash(&["./a"])]
#[case::double_slashes(&[".//a//b"])]
#[case::through_a_parent(&["a/b/../b"])]
#[case::down_and_back_up(&["a/.."])]
#[case::a_dotted_directory_by_name(&["a/.dotted"])]
#[case::a_vendor_directory_by_name(&["a/vendor"])]
#[case::a_dotted_root_by_name(&[".git"])]
#[case::a_dotted_root_without_excludes(&["-e", "", ".git"])]
#[case::odd_extensions_by_name(&["a/notes.txt", "a/noext", "a/upper.JSONNET", "a/.jsonnet"])]
#[case::files_then_directories(&["z.jsonnet", "a/b", "a/b/lib.libsonnet"])]
#[case::the_same_file_twice(&["a/b/lib.libsonnet", "a/b/lib.libsonnet"])]
#[case::the_same_file_twice_tested(&["-t", "a/b/lib.libsonnet", "a/b/lib.libsonnet"])]
fn fmt_walks_like_tk(#[case] args: &[&str]) {
	let tk = run_in(WALK, "tk", args, None);
	let rtk = run_in(WALK, RTK, args, None);
	assert_eq!(tk, rtk, "rtk fmt {args:?}");
}

/// Run from below the tree, so the walk is spelled with `..` and its paths
/// start with a dot.
#[rstest::rstest]
#[case::parent(&[".."])]
#[case::parent_without_excludes(&["-e", "", ".."])]
#[case::sibling(&["../b"])]
#[case::sibling_without_excludes(&["-e", "", "../b"])]
#[case::named_through_the_parent(&["../b/c/deep.jsonnet"])]
fn fmt_walks_up_like_tk(#[case] args: &[&str]) {
	// `..` from `a/b/c` is `a/b`; give it a sibling worth finding.
	let outcome = |binary| {
		let dir = stage(WALK);
		fs::create_dir_all(dir.path().join("a/b/b/c")).unwrap();
		fs::write(dir.path().join("a/b/b/c/deep.jsonnet"), "{c:1}").unwrap();
		run_from(&dir, "a/b/c", binary, args, None)
	};
	let tk = outcome("tk");
	assert_eq!(tk, outcome(RTK), "rtk fmt {args:?}");
}

/// A walk below an absolute path matches excludes against it, and a temporary
/// directory is dotted, so `**/.*` takes everything; without excludes it is
/// all found.
#[rstest::rstest]
#[case::with_default_excludes(&[])]
#[case::without_excludes(&["-e", ""])]
fn fmt_walks_an_absolute_path_like_tk(#[case] flags: &[&str]) {
	let outcome = |binary| {
		let dir = stage(WALK);
		let root = dir.path().join("a").display().to_string();
		let mut args = flags.to_vec();
		args.push(&root);
		let mut outcome = run_at(&dir, binary, &args, None);
		outcome.stdout = outcome.stdout.replace(&root, "<root>");
		outcome.stderr = outcome.stderr.replace(&root, "<root>");
		outcome
	};
	let tk = outcome("tk");
	assert_eq!(tk, outcome(RTK), "rtk fmt {flags:?} <abs>");
}

#[test]
fn fmt_of_an_empty_directory_matches_tk() {
	let outcome = |binary| {
		let dir = stage(&[]);
		fs::create_dir(dir.path().join("empty")).unwrap();
		run_at(&dir, binary, &["-t", "-v", "empty"], None)
	};
	let tk = outcome("tk");
	assert_eq!(tk.code, Some(0), "{tk:?}");
	assert_eq!(tk, outcome(RTK));
}

/// `real/` holds a file and a directory; links point at each, and at nothing.
#[cfg(unix)]
const LINKED: &[(&str, &str)] = &[
	("real/f.jsonnet", "{f:1}"),
	("real/sub/s.jsonnet", "{s:1}"),
	("tree/t.jsonnet", "{t:1}"),
];

/// A link inside a walk is taken by its name and written through, whatever it
/// points at, unless it points at a directory, which is not followed.
#[cfg(unix)]
#[rstest::rstest]
#[case::link_to_a_file_in_a_walk(&[("tree/l.jsonnet", "../real/f.jsonnet")], &["tree"])]
#[case::link_to_a_file_with_another_extension(&[("tree/l.txt", "../real/f.jsonnet")], &["tree"])]
#[case::link_with_a_jsonnet_name_to_a_text_file(&[("tree/l.jsonnet", "../tree/t.jsonnet")], &["-t", "tree"])]
#[case::link_to_a_directory_in_a_walk(&[("tree/sub", "../real/sub")], &["tree"])]
#[case::link_to_a_file_by_name(&[("l.jsonnet", "real/f.jsonnet")], &["l.jsonnet"])]
#[case::link_to_a_file_by_name_with_another_extension(&[("l", "real/f.jsonnet")], &["l"])]
fn fmt_follows_links_like_tk(#[case] links: &[(&str, &str)], #[case] args: &[&str]) {
	let (tk, rtk) = both_with_links(LINKED, links, "", args, None);
	assert_eq!(tk, rtk, "rtk fmt {args:?} with {links:?}");
}

/// A dangling link fails when it is read, a named one already when it is
/// looked for, and a link to a directory with a Jsonnet name when it is read;
/// all before anything is written.
#[cfg(unix)]
#[rstest::rstest]
#[case::dangling_in_a_walk(&[("tree/l.jsonnet", "../missing.jsonnet")], &["tree"])]
#[case::dangling_by_name(&[("l.jsonnet", "missing.jsonnet")], &["l.jsonnet"])]
#[case::link_to_a_directory_with_a_jsonnet_name(&[("tree/d.jsonnet", "../real/sub")], &["tree"])]
#[case::dangling_named_after_a_good_file(&[("l.jsonnet", "missing.jsonnet")], &["tree", "l.jsonnet"])]
fn fmt_fails_on_dangling_links_like_tk(#[case] links: &[(&str, &str)], #[case] args: &[&str]) {
	let (tk, rtk) = both_with_links(LINKED, links, "", args, None);
	assert_eq!(tk.code, Some(1), "{tk:?}");
	assert_same_but_stderr(tk, rtk, &format!("rtk fmt {args:?} with {links:?}"));
}

/// A dangling link with another extension is never read, so it is no failure.
#[cfg(unix)]
#[test]
fn fmt_skips_a_dangling_link_it_would_not_take() {
	let (tk, rtk) = both_with_links(LINKED, &[("tree/l.txt", "../missing")], "", &["tree"], None);
	assert_eq!(tk.code, Some(0), "{tk:?}");
	assert_eq!(tk, rtk);
}

const FLAGS: &[(&str, &str)] = &[
	("clean.jsonnet", "{ a: 1 }\n"),
	("dirty.jsonnet", "{a:1}"),
	("lib/clean.libsonnet", "[]\n"),
];

#[rstest::rstest]
#[case::test_finds_changes(&["-t", "."])]
#[case::test_finds_none(&["-t", "clean.jsonnet", "lib"])]
#[case::test_verbosely(&["-t", "-v", "."])]
#[case::test_verbosely_and_clean(&["--test", "--verbose", "lib"])]
#[case::stdout_verbosely(&["--stdout", "-v", "."])]
#[case::stdout_of_clean_files(&["--stdout", "clean.jsonnet", "lib"])]
#[case::stdout_and_test_verbosely(&["--stdout", "-t", "-v", "."])]
#[case::stdout_and_test_of_clean_files(&["--stdout", "-t", "lib"])]
#[case::write_verbosely(&["-v", "."])]
#[case::write_when_clean(&["lib", "clean.jsonnet"])]
#[case::flags_after_paths(&[".", "-t"])]
#[case::short_flags_combined(&["-tv", "."])]
fn fmt_flags_match_tk(#[case] args: &[&str]) {
	let tk = run_in(FLAGS, "tk", args, None);
	let rtk = run_in(FLAGS, RTK, args, None);
	assert_eq!(tk, rtk, "rtk fmt {args:?}");
}

#[test]
fn fmt_test_exits_16_for_unformatted_files() {
	let tk = run_in(FLAGS, "tk", &["-t", "dirty.jsonnet"], None);
	assert_eq!(tk.code, Some(16), "{tk:?}");
	assert_eq!(tk, run_in(FLAGS, RTK, &["-t", "dirty.jsonnet"], None));
}

#[rstest::rstest]
#[case::stdout_flag(&["--stdout", "-"], "{a:1}")]
#[case::verbose_flag(&["-v", "-"], "{a:1}")]
#[case::test_and_stdout(&["-t", "--stdout", "-"], "{a:1}")]
#[case::excludes_are_ignored(&["-e", "*", "-"], "{a:1}")]
#[case::bad_excludes_are_not_compiled(&["-e", "[z-a]", "-"], "{a:1}")]
#[case::no_trailing_newline(&["-t", "-"], "{ a: 1 }")]
fn fmt_stdin_flags_match_tk(#[case] args: &[&str], #[case] stdin: &str) {
	let tk = run_in(FLAGS, "tk", args, Some(stdin));
	let rtk = run_in(FLAGS, RTK, args, Some(stdin));
	assert_eq!(tk, rtk, "rtk fmt {args:?} < {stdin:?}");
}

/// Nothing to parse is a parse error.
#[rstest::rstest]
#[case::empty(&["-"], "")]
#[case::only_whitespace(&["-t", "-"], "  \n\n")]
#[case::only_a_comment(&["-"], "// c\n")]
fn fmt_stdin_fails_like_tk(#[case] args: &[&str], #[case] stdin: &str) {
	let tk = run_in(FLAGS, "tk", args, Some(stdin));
	let rtk = run_in(FLAGS, RTK, args, Some(stdin));
	assert_eq!(tk.code, Some(1), "{tk:?}");
	assert_same_but_stderr(tk, rtk, &format!("rtk fmt {args:?} < {stdin:?}"));
}

/// tk's usage errors exit 1, as every other error does.
#[rstest::rstest]
#[case::unknown_flag(&["--bogus", "."])]
#[case::path_that_looks_like_a_flag(&["-x/y.jsonnet"])]
#[case::no_paths(&[])]
#[ignore = "rtk diverges: clap exits 2 on a usage error where tk exits 1"]
fn fmt_usage_errors_exit_like_tk(#[case] args: &[&str]) {
	let tk = run_in(FLAGS, "tk", args, None);
	let rtk = run_in(FLAGS, RTK, args, None);
	assert_same_but_stderr(tk, rtk, &format!("rtk fmt {args:?}"));
}

/// Discovery happens for every path before anything is formatted, so a
/// missing path leaves every file alone; a file that does not parse stops the
/// files after it, but those before it have been written.
#[rstest::rstest]
#[case::missing_after_a_dirty_file(&["dirty.jsonnet", "missing"])]
#[case::missing_before_a_dirty_file(&["missing", "dirty.jsonnet"])]
#[case::stdin_among_other_paths(&["dirty.jsonnet", "-"])]
#[case::unparseable_between_dirty_files(&["dirty.jsonnet", "bad.jsonnet", "lib"])]
#[case::unparseable_in_a_walk(&["."])]
#[case::unparseable_when_testing(&["-t", "."])]
#[case::unparseable_to_stdout(&["--stdout", "."])]
#[case::unparseable_verbosely(&["-v", "."])]
#[case::duplicate_field_in_a_walk(&["dup"])]
#[case::invalid_exclude(&["-e", "[z-a]", "dirty.jsonnet"])]
#[case::invalid_exclude_among_good_ones(&["-e", "a,[,b", "dirty.jsonnet"])]
fn fmt_fails_part_way_like_tk(#[case] args: &[&str]) {
	let tree = [
		("dirty.jsonnet", "{a:1}"),
		("bad.jsonnet", "{a:"),
		("lib/dirty.libsonnet", "[1,2]"),
		("zz.jsonnet", "{z:1}"),
		("dup/d.jsonnet", "{a: 1, a: 2}"),
	];
	let tk = run_in(&tree, "tk", args, None);
	let rtk = run_in(&tree, RTK, args, None);
	assert_eq!(tk.code, Some(1), "{tk:?}");
	assert_same_but_stderr(tk, rtk, &format!("rtk fmt {args:?}"));
}

/// `-e` splits on commas, replaces the defaults, adds up when repeated and
/// takes a value that starts with a hyphen.
#[rstest::rstest]
#[case::comma_separated(&["-e", "a/**,z.*", "."])]
#[case::splits_inside_braces(&["-e", "{a,b}/**", "."])]
#[case::repeated(&["-e", "a/**", "-e", "z.*", "."])]
#[case::repeated_long(&["--exclude", "a/**", "--exclude=z.*", "."])]
#[case::replaces_the_defaults(&["-e", "z.*", "."])]
#[case::empty_items(&["-e", ",,", "."])]
#[case::leading_hyphen(&["-e", "-*", "."])]
#[case::leading_hyphen_attached(&["--exclude=-x/**", "."])]
#[case::leading_hyphen_short_attached(&["-e-x/**", "."])]
#[case::excludes_do_not_apply_to_named_files(&["-e", "**", "z.jsonnet", "./-x/y.jsonnet"])]
#[case::excludes_match_the_walked_spelling(&["-e", "a/*", "./a"])]
#[case::excludes_match_the_cleaned_spelling(&["-e", "./a/*", "./a"])]
#[case::exclude_with_overlap(&["-e", "a/*/deep.jsonnet", "."])]
fn fmt_excludes_like_tk(#[case] args: &[&str]) {
	let tree = [
		("a/deep.jsonnet", "{a:1}"),
		("a/b/deep.jsonnet", "{a:1}"),
		("b/x.jsonnet", "{b:1}"),
		("-x/y.jsonnet", "{y:1}"),
		("z.jsonnet", "{z:1}"),
		(".dot.jsonnet", "{d:1}"),
		("vendor/v.libsonnet", "{v:1}"),
	];
	let tk = run_in(&tree, "tk", args, None);
	let rtk = run_in(&tree, RTK, args, None);
	assert_eq!(tk, rtk, "rtk fmt {args:?}");
}

/// rtk's own: what each project's `tkrc.yaml` asks for.
#[rstest::rstest]
#[case::explicit_go(&[("tkrc.yaml", "spec:\n  fmt:\n    quirks: go\n"), ("m.jsonnet", "[1_000]")], &["."], "m.jsonnet", "[1000]\n")]
#[case::fmt_without_quirks(&[("tkrc.yaml", "spec:\n  fmt: {}\n"), ("m.jsonnet", "[1_000]")], &["."], "m.jsonnet", "[1000]\n")]
#[case::without_the_rest_of_the_file(&[("tkrc.yaml", "spec: {fmt: {quirks: jrsonnet}}\n"), ("m.jsonnet", "[1_000]")], &["."], "m.jsonnet", "[1_000]\n")]
#[case::with_the_rest_of_the_file(
	&[("tkrc.yaml", "apiVersion: tanka.dev/v1alpha1\nkind: Rc\nmetadata: {}\nspec:\n  fmt:\n    quirks: jrsonnet\n"), ("m.jsonnet", "[1_000]")],
	&["."], "m.jsonnet", "[1_000]\n",
)]
#[case::from_far_above(&[("tkrc.yaml", "spec:\n  fmt:\n    quirks: jrsonnet\n"), ("a/b/c/m.jsonnet", "[1_000]")], &["a/b/c/m.jsonnet"], "a/b/c/m.jsonnet", "[1_000]\n")]
#[case::through_a_walk(&[("p/tkrc.yaml", "spec:\n  fmt:\n    quirks: jrsonnet\n"), ("p/a/b/m.jsonnet", "[1_000]")], &["p"], "p/a/b/m.jsonnet", "[1_000]\n")]
#[case::jsonnetfile_alone_is_go(&[("jsonnetfile.json", "{}"), ("m.jsonnet", "[1_000]")], &["."], "m.jsonnet", "[1000]\n")]
#[case::flag_go_beats_jrsonnet(&[("tkrc.yaml", "spec:\n  fmt:\n    quirks: jrsonnet\n"), ("m.jsonnet", "[1_000]")], &["--quirks", "go", "."], "m.jsonnet", "[1000]\n")]
#[case::flag_beats_a_malformed_tkrc(&[("tkrc.yaml", "spec: [\n"), ("m.jsonnet", "[1_000]")], &["--quirks", "jrsonnet", "."], "m.jsonnet", "[1_000]\n")]
#[case::excluded_project_is_not_read(&[("vendor/tkrc.yaml", "spec: [\n"), ("vendor/v.jsonnet", "[1_000]"), ("m.jsonnet", "[1_000]")], &["."], "m.jsonnet", "[1000]\n")]
fn fmt_follows_tkrc(
	#[case] tree: &[(&str, &str)],
	#[case] args: &[&str],
	#[case] path: &str,
	#[case] expected: &str,
) {
	let outcome = run_in(tree, RTK, args, None);
	assert_eq!(outcome.code, Some(0), "{outcome:?}");
	assert_eq!(outcome.tree[path], expected.as_bytes(), "{outcome:?}");
}

/// rtk's own: stdin takes the working directory's project, or the flag.
#[rstest::rstest]
#[case::from_a_subdirectory("sub", &["-"], "[1_000]\n")]
#[case::flag_beats_the_project("", &["--quirks", "go", "-"], "[1000]\n")]
fn fmt_stdin_follows_tkrc(#[case] cwd: &str, #[case] args: &[&str], #[case] expected: &str) {
	let dir = stage(&[
		("tkrc.yaml", "spec:\n  fmt:\n    quirks: jrsonnet\n"),
		("sub/x.jsonnet", "{}"),
	]);
	let outcome = run_from(&dir, cwd, RTK, args, Some("[1_000]"));
	assert_eq!(outcome.code, Some(0), "{outcome:?}");
	assert_eq!(outcome.stdout, expected);
}

/// rtk's own: an invalid `--quirks` is refused before anything is touched.
#[test]
fn fmt_refuses_unknown_quirks() {
	let outcome = run_in(FLAGS, RTK, &["--quirks", "c++", "."], None);
	assert_eq!(outcome.code, Some(2), "{outcome:?}");
	assert_eq!(outcome.tree["dirty.jsonnet"], b"{a:1}");
}

#[cfg(unix)]
#[test]
fn walks_and_reports_non_utf8_paths() {
	use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

	let dir = tempfile::tempdir().unwrap();
	let path = |bytes: &[u8]| dir.path().join(OsStr::from_bytes(bytes));
	let run = |args: &[&str]| {
		Command::new(env!("CARGO_BIN_EXE_rtk"))
			.arg("fmt")
			.args(args)
			.current_dir(dir.path())
			.output()
			.unwrap()
	};
	fs::create_dir(path(b"d\xff")).unwrap();
	for name in [b"caf\xe9.jsonnet".as_slice(), b"d\xff/a.jsonnet"] {
		fs::write(path(name), "[1,2]").unwrap();
	}
	assert!(run(&["."]).status.success());
	for name in [b"caf\xe9.jsonnet".as_slice(), b"d\xff/a.jsonnet"] {
		assert_eq!(fs::read(path(name)).unwrap(), b"[1, 2]\n");
	}

	fs::write(path(b"\xff.jsonnet"), "[1,2]").unwrap();
	fs::write(path("�.jsonnet".as_bytes()), "[1, 2]\n").unwrap();
	let output = run(&["--test", "."]);
	assert_eq!(output.status.code(), Some(16));
	assert_eq!(
		output.stderr,
		b"The following files are not properly formatted:\n\xff.jsonnet\n"
	);
}
