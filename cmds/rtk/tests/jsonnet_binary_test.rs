#![cfg(unix)]

use std::{fs, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn binary_selection_uses_project_configuration_for_cli_and_environment_choices() {
	let directory = tempfile::tempdir().unwrap();
	fs::write(directory.path().join("jsonnetfile.json"), "{}").unwrap();
	let path = directory.path().join("main.jsonnet");
	fs::write(&path, "{ result: 'embedded' }").unwrap();
	fs::write(
		directory.path().join("spec.json"),
		r#"{
			"apiVersion": "tanka.dev/v1alpha1",
			"kind": "Environment",
			"metadata": {},
			"spec": {
				"namespace": "dev",
				"exportJsonnetImplementation": "binary:./test jrsonnet"
			}
		}"#,
	)
	.unwrap();
	let executable = directory.path().join("test jrsonnet");
	fs::write(
		&executable,
		r#"#!/bin/sh
while [ "$#" -gt 1 ]; do
    case "$1" in
        --max-stack) stack=$2; shift ;;
        --ext-code) case "$2" in who='"a=b"') ext=1 ;; esac; shift ;;
        --tla-code) case "$2" in count=2+2) tla=1 ;; esac; shift ;;
        -e) snippet=1 ;;
    esac
    shift
done
[ "$stack/$ext/$tla" = "72/1/1" ] || exit 2
if [ "$snippet" = 1 ]; then
    printf '"external snippet"\n'
else
    [ -f "$1" ] || exit 3
    printf '{"result":"external file"}\n'
fi
"#,
	)
	.unwrap();
	fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();

	// Resolve the relative executable through the same working directory as tk.
	let eval_command = |args: &[&str]| {
		let output = Command::new(env!("CARGO_BIN_EXE_rtk"))
			.current_dir(directory.path())
			.args(["eval", "--max-stack", "72", "--ext-str", "who=a=b"])
			.args(["--tla-code", "count=2+2"])
			.args(args)
			.arg(&path)
			.output()
			.unwrap();
		assert!(
			output.status.success(),
			"{}",
			String::from_utf8_lossy(&output.stderr),
		);
		serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
	};
	let cli_binary = ["--jsonnet-implementation", "binary:./test jrsonnet"];
	assert_eq!(eval_command(&cli_binary)["result"], "embedded");
	assert_eq!(eval_command(&[])["result"], "embedded");

	let rc = directory.path().join("tkrc.yaml");
	fs::write(&rc, "spec:\n  zealouslyUseNativeImplementation: false\n").unwrap();
	assert_eq!(eval_command(&cli_binary)["result"], "external file");
	assert_eq!(eval_command(&[])["result"], "external file");

	fs::write(
		&rc,
		"spec:\n  jsonnetImplementation: binary:./test jsonnet\n",
	)
	.unwrap();
	fs::hard_link(executable, directory.path().join("test jsonnet")).unwrap();
	assert_eq!(eval_command(&[])["result"], "external file");

	fs::write(
		rc,
		"spec:\n  zealouslyUseNativeImplementation: false\n  jsonnetImplementation: jrsonnet\n",
	)
	.unwrap();
	assert_eq!(eval_command(&[])["result"], "embedded");
	assert_eq!(
		eval_command(&[
			"--jsonnet-implementation",
			"binary:./test jrsonnet",
			"--eval",
			"result",
		]),
		"external snippet"
	);
}

#[test]
fn binary_configuration_forwards_flags_and_only_explicit_stack_limits() {
	let directory = tempfile::tempdir().unwrap();
	fs::write(directory.path().join("main.jsonnet"), "{}").unwrap();
	fs::write(
		directory.path().join("spec.json"),
		r#"{
			"apiVersion": "tanka.dev/v1alpha1",
			"kind": "Environment",
			"metadata": {},
			"spec": {
				"namespace": "dev",
				"exportJsonnetImplementation": {
					"type": "binary:./test-jsonnet",
					"flags": {"mode": "environment"}
				}
			}
		}"#,
	)
	.unwrap();
	let executable = directory.path().join("test-jsonnet");
	fs::write(
		&executable,
		r#"#!/bin/sh
mode=default
switch=false
trace=default
stack=default
while [ "$#" -gt 1 ]; do
    case "$1" in
        --mode) mode=$2; shift ;;
        --switch) switch=true ;;
        -t) trace=$2; shift ;;
        --max-stack) stack=$2; shift ;;
    esac
    shift
done
printf '{"mode":"%s","switch":%s,"trace":"%s","stack":"%s","number":-2.0945071183381194}\n' "$mode" "$switch" "$trace" "$stack"
"#,
	)
	.unwrap();
	fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
	let rc = directory.path().join("tkrc.yaml");
	fs::write(
		&rc,
		r#"spec:
  jsonnetImplementation:
    type: binary:./test-jsonnet
    flags:
      mode: "project with spaces"
      --switch: ""
      -t: "12"
"#,
	)
	.unwrap();

	let eval = |args: &[&str]| {
		let output = Command::new(env!("CARGO_BIN_EXE_rtk"))
			.current_dir(directory.path())
			.arg("eval")
			.args(args)
			.arg(".")
			.output()
			.unwrap();
		assert!(
			output.status.success(),
			"{}",
			String::from_utf8_lossy(&output.stderr)
		);
		serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
	};

	let project = eval(&[]);
	assert_eq!(project["mode"], "project with spaces");
	assert_eq!(project["switch"], true);
	assert_eq!(project["trace"], "12");
	assert_eq!(project["stack"], "default");
	assert_eq!(
		project["number"].as_f64().unwrap().to_bits(),
		(-2.094_507_118_338_119_4_f64).to_bits()
	);

	fs::write(rc, "spec:\n  maxStackDepth: 81\n").unwrap();
	let environment = eval(&[]);
	assert_eq!(environment["mode"], "environment");
	assert_eq!(environment["stack"], "81");
	assert_eq!(eval(&["--max-stack", "53"])["stack"], "53");
	assert_eq!(eval(&["--max-stack", "0"])["stack"], "default");

	let cli = eval(&["--jsonnet-implementation", "binary:./test-jsonnet"]);
	assert_eq!(cli["mode"], "default");
	assert_eq!(cli["stack"], "81");
}

#[test]
fn binary_failures_reach_the_cli() {
	let directory = tempfile::tempdir().unwrap();
	fs::write(directory.path().join("jsonnetfile.json"), "{}").unwrap();
	fs::write(directory.path().join("main.jsonnet"), "{}").unwrap();

	let executable = directory.path().join("test-jsonnet");
	let evaluate = || {
		let output = Command::new(env!("CARGO_BIN_EXE_rtk"))
			.current_dir(directory.path())
			.args([
				"eval",
				"--jsonnet-implementation",
				"binary:./test-jsonnet",
				".",
			])
			.output()
			.unwrap();
		assert!(!output.status.success());
		String::from_utf8(output.stderr).unwrap()
	};
	assert!(evaluate().contains("running Jsonnet binary"));

	fs::write(
		&executable,
		"#!/bin/sh\nprintf 'interpreter diagnostic' >&2\nexit 4\n",
	)
	.unwrap();
	fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
	assert!(evaluate().contains("interpreter diagnostic"));

	fs::write(executable, "#!/bin/sh\nprintf 'garbage'\n").unwrap();
	assert!(evaluate().contains("returned invalid JSON"));
}
