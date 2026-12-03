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
	let dir = tempfile::tempdir().unwrap();
	for (path, content) in TREE {
		let path = dir.path().join(path);
		fs::create_dir_all(path.parent().unwrap()).unwrap();
		fs::write(path, content).unwrap();
	}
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
