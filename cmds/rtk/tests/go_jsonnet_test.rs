//! `--jsonnet-implementation go` through the rtk binary.
//!
//! With the `go-jsonnet` feature, go-jsonnet evaluates; without it, asking for
//! it fails and says how to get it. Each build checks its own half.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

/// A project with one static environment that needs none of Tanka's native
/// functions, at `environments/dev`.
fn project() -> tempfile::TempDir {
	let directory = tempfile::tempdir().unwrap();
	let root = directory.path();
	let environment = root.join("environments/dev");
	fs::create_dir_all(&environment).unwrap();
	fs::create_dir(root.join("lib")).unwrap();
	fs::write(root.join("jsonnetfile.json"), "{}").unwrap();
	fs::write(root.join("lib/greeting.libsonnet"), "'hello from lib'").unwrap();
	fs::write(
		environment.join("spec.json"),
		r#"{"apiVersion":"tanka.dev/v1alpha1","kind":"Environment","metadata":{"name":"dev"},"spec":{"namespace":"dev"}}"#,
	)
	.unwrap();
	fs::write(
		environment.join("main.jsonnet"),
		r"local tk = import 'tk';
		{
			config: {
				apiVersion: 'v1', kind: 'ConfigMap',
				metadata: { name: 'demo', namespace: tk.env.spec.namespace },
				data: { greeting: import 'greeting.libsonnet', float: std.toString(0.6) },
			},
		}",
	)
	.unwrap();
	directory
}

fn rtk(directory: &Path, arguments: &[&str]) -> Output {
	Command::new(env!("CARGO_BIN_EXE_rtk"))
		.current_dir(directory)
		.args(arguments)
		// A backtrace after the diagnostic is not part of what is compared.
		.env("RUST_BACKTRACE", "0")
		.output()
		.expect("rtk runs")
}

#[cfg(feature = "go-jsonnet")]
fn stdout(output: &Output) -> String {
	assert!(
		output.status.success(),
		"rtk failed:\n{}",
		String::from_utf8_lossy(&output.stderr)
	);
	String::from_utf8(output.stdout.clone()).unwrap()
}

#[cfg(not(feature = "go-jsonnet"))]
#[test]
fn asking_for_go_jsonnet_without_it_says_how_to_get_it() {
	let project = project();
	for spelling in ["go", "go-jsonnet"] {
		let output = rtk(
			project.path(),
			&[
				"eval",
				"environments/dev",
				"--jsonnet-implementation",
				spelling,
			],
		);
		assert!(!output.status.success(), "{spelling} evaluated anyway");
		let stderr = String::from_utf8_lossy(&output.stderr);
		assert!(
			stderr.contains("go-jsonnet was selected, but this rtk was built without it")
				&& stderr.contains("--features go-jsonnet"),
			"{spelling}: {stderr}"
		);
	}
}

#[cfg(feature = "go-jsonnet")]
#[test]
fn eval_uses_go_jsonnet() {
	let project = project();
	let output = rtk(
		project.path(),
		&["eval", "environments/dev", "--jsonnet-implementation", "go"],
	);
	let evaluated: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
	assert_eq!(
		evaluated["config"]["data"],
		serde_json::json!({ "float": "0.59999999999999998", "greeting": "hello from lib" })
	);
	assert_eq!(evaluated["config"]["metadata"]["namespace"], "dev");
}

#[cfg(feature = "go-jsonnet")]
#[test]
fn show_uses_go_jsonnet() {
	let project = project();
	let output = rtk(
		project.path(),
		&[
			"show",
			"environments/dev",
			"--dangerous-allow-redirect",
			"--jsonnet-implementation",
			"go-jsonnet",
		],
	);
	let shown = stdout(&output);
	assert!(shown.contains("greeting: hello from lib"), "{shown}");
	assert!(shown.contains("float: \"0.59999999999999998\""), "{shown}");
	assert!(shown.contains("namespace: dev"), "{shown}");
}

#[cfg(feature = "go-jsonnet")]
#[test]
fn export_uses_go_jsonnet() {
	let project = project();
	let output = rtk(
		project.path(),
		&[
			"export",
			"out",
			"environments/dev",
			"--jsonnet-implementation",
			"go",
		],
	);
	stdout(&output);
	let exported = fs::read_to_string(project.path().join("out/v1.ConfigMap-demo.yaml")).unwrap();
	assert!(exported.contains("greeting: hello from lib"), "{exported}");
	assert!(
		exported.contains("float: \"0.59999999999999998\""),
		"{exported}"
	);
}

/// A project can ask for go-jsonnet without anything on the command line.
#[cfg(feature = "go-jsonnet")]
#[test]
fn a_project_can_ask_for_go_jsonnet() {
	let project = project();
	fs::write(
		project.path().join("tkrc.yaml"),
		"spec:\n  jsonnetImplementation: go\n",
	)
	.unwrap();
	fs::write(
		project.path().join("environments/dev/main.jsonnet"),
		"{ sha256: std.native('sha256')('foo'), memoize: std.native('rtkMemoize') != null }",
	)
	.unwrap();
	let output = rtk(project.path(), &["eval", "environments/dev"]);
	assert_eq!(
		serde_json::from_str::<serde_json::Value>(&stdout(&output)).unwrap(),
		serde_json::json!({
			"sha256": "2c26b46b68ffc68ff99b453c1d30413413422d706483bfa0f98a5e886266e7ae",
			"memoize": false,
		})
	);
}

/// go-jsonnet names the snippet wrapping an entrypoint after the environment's
/// base directory, as Tanka's goimpl does. For this environment, `tk eval -e a
/// environments/dev` reports (tabs shown as spaces):
///
/// ```text
/// RUNTIME ERROR: boom
///     <root>/environments/dev/main.jsonnet:1:6-18    object <anonymous>
///     <root>/environments/dev:3:3-9    $
///     During evaluation
///
/// ```
///
/// rtk reports the same lines, except for where in the snippet the frame is:
/// tk's wrapper puts `main.a` on a line of its own, rtk's puts it on the first
/// line after the import, so its column depends on how long the path is.
#[cfg(feature = "go-jsonnet")]
#[test]
fn eval_names_the_snippet_as_tk_does() {
	let project = project();
	fs::write(
		project.path().join("environments/dev/main.jsonnet"),
		"{ a: error 'boom' }",
	)
	.unwrap();
	let output = rtk(
		project.path(),
		&[
			"eval",
			"-e",
			"a",
			"environments/dev",
			"--jsonnet-implementation",
			"go",
		],
	);
	assert!(!output.status.success());
	// rtk reports the path with its symlinks resolved, and macOS's temporary
	// directory is behind one.
	let root = project.path().canonicalize().unwrap();
	let stderr = String::from_utf8(output.stderr)
		.unwrap()
		.replace(&root.display().to_string(), "<root>");
	let diagnostic = &stderr[stderr.find("RUNTIME ERROR").expect("a diagnostic")..];
	let lines = diagnostic.lines().collect::<Vec<_>>();
	// go-jsonnet ends its report with a newline, and tk prints a blank line
	// after it too.
	assert_eq!(lines.len(), 5, "{diagnostic}");
	assert_eq!(lines[0], "RUNTIME ERROR: boom");
	assert_eq!(
		lines[1],
		"\t<root>/environments/dev/main.jsonnet:1:6-18\tobject <anonymous>"
	);
	let (location, frame) = lines[2]
		.split_once('\t')
		.map(|(_, rest)| rest)
		.and_then(|rest| rest.split_once('\t'))
		.expect("a frame");
	assert_eq!(frame, "$", "{diagnostic}");
	assert!(
		location.starts_with("<root>/environments/dev:1:"),
		"{diagnostic}"
	);
	assert_eq!(lines[3], "\tDuring evaluation\t");
	assert_eq!(lines[4], "");
}
