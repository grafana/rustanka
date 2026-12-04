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
	let dir = stage(tree);
	let mut child = Command::new(binary)
		.arg("fmt")
		.args(args)
		.current_dir(dir.path())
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
