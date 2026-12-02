#![cfg(unix)]

use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

use serde_json::{json, Value};

const MANIFEST: &str = "jsonnetfile.json";
const LOCK: &str = "jsonnetfile.lock.json";

#[test]
fn exposes_jb_help_and_version_flags() {
	let project = tempfile::tempdir().unwrap();
	for (args, expected) in [
		(&[][..], "install"),
		(&["--help-long"][..], "rewrite"),
		(&["--help-man"][..], ".TH"),
		(&["install", "--version"][..], "v0.6.0"),
	] {
		let output = Command::new(env!("CARGO_BIN_EXE_rtk"))
			.current_dir(project.path())
			.arg("bundler")
			.args(args)
			.output()
			.unwrap();
		assert!(output.status.success(), "{:?}", output.stderr);
		assert!(String::from_utf8(output.stdout).unwrap().contains(expected));
	}
	assert!(!project.path().join(MANIFEST).exists());
}

#[test]
fn installs_local_dependencies_with_jb_file_format() {
	let project = tempfile::tempdir().unwrap();
	let project = project.path();
	let cli = |args: &[&str]| bundler(project, args, None);

	assert!(!cli(&["install"]));
	assert!(cli(&["init"]));
	assert!(!cli(&["init"]));
	assert_eq!(
		fs::read_to_string(project.join(MANIFEST)).unwrap(),
		"{\n  \"version\": 1,\n  \"dependencies\": [],\n  \"legacyImports\": true\n}\n"
	);
	assert!(!cli(&["update"]));

	fs::create_dir_all(project.join("packages/outer")).unwrap();
	fs::create_dir_all(project.join("packages/inner")).unwrap();
	fs::write(
		project.join("packages/outer").join(MANIFEST),
		br#"{"version":1,"dependencies":[{"source":{"local":{"directory":"../inner"}},"version":""}]}"#,
	)
	.unwrap();
	let vendor = project.join("deps");
	assert!(cli(&[
		"-q",
		"install",
		"./packages/outer",
		"--jsonnetpkg-home=deps"
	]));
	assert_eq!(
		fs::read_link(vendor.join("outer")).unwrap(),
		Path::new("../packages/outer")
	);
	assert_eq!(
		fs::read_link(vendor.join("inner")).unwrap(),
		Path::new("../packages/inner")
	);
	assert_eq!(
		read_json(project, LOCK),
		json!({
			"version": 1,
			"dependencies": [
				{"source": {"local": {"directory": "../inner"}}, "version": ""},
				{"source": {"local": {"directory": "packages/outer"}}, "version": ""}
			],
			"legacyImports": false
		})
	);
}

#[test]
fn keeps_git_pins_and_updates_only_requested_dependencies() {
	let project = tempfile::tempdir().unwrap();
	let project = project.path();
	let git = mock_git(project);
	let cli = |args: &[&str]| bundler(project, args, Some(&git));
	assert!(cli(&["init"]));
	assert!(cli(&[
		"-q",
		"install",
		"example.org/lib/foo@v1",
		"example.org/lib/bar@v1"
	]));
	let vendor = project.join("vendor");
	let foo = vendor.join("example.org/lib/foo/main.libsonnet");
	let bar = vendor.join("example.org/lib/bar/main.libsonnet");
	assert_eq!(
		fs::read_link(vendor.join("foo")).unwrap(),
		Path::new("example.org/lib/foo")
	);
	assert_eq!(fs::read_to_string(&foo).unwrap(), "first");
	let pinned = fs::read(project.join(LOCK)).unwrap();
	let lock = read_json(project, LOCK);
	assert_eq!(
		lock["dependencies"][0]["version"],
		"1111111111111111111111111111111111111111"
	);
	assert_eq!(
		lock["dependencies"][0]["sum"],
		"p5N7ZLjKpY8Dchu2us9ceMsjX+vg5wsbhM2ZVBRhoI4="
	);

	fs::write(project.join("revision"), "second").unwrap();
	fs::create_dir(vendor.join("obsolete")).unwrap();
	fs::write(vendor.join("loose-file"), "").unwrap();
	assert!(cli(&["-q", "install"]));
	assert_eq!(fs::read(&foo).unwrap(), b"first");
	assert_eq!(fs::read(project.join(LOCK)).unwrap(), pinned);
	assert!(!vendor.join("obsolete").exists());
	assert!(vendor.join("loose-file").is_file());

	let manifest = fs::read(project.join(MANIFEST)).unwrap();
	assert!(cli(&["-q", "update", "example.org/lib/foo@ignored"]));
	assert_eq!(fs::read(&foo).unwrap(), b"second");
	assert_eq!(fs::read(&bar).unwrap(), b"first");
	assert_eq!(fs::read(project.join(MANIFEST)).unwrap(), manifest);

	let lock = fs::read(project.join(LOCK)).unwrap();
	fs::write(&bar, "local edit").unwrap();
	assert!(!cli(&["-q", "install"]));
	assert_eq!(fs::read(project.join(LOCK)).unwrap(), lock);
}

#[test]
fn rewrites_imports_from_lock_without_legacy_links() {
	let project = tempfile::tempdir().unwrap();
	let project = project.path();
	let git = mock_git(project);
	let cli = |args: &[&str]| bundler(project, args, Some(&git));
	fs::write(
		project.join(MANIFEST),
		r#"{"version":1,"dependencies":[],"legacyImports":false}"#,
	)
	.unwrap();
	assert!(cli(&[
		"-q",
		"install",
		"-1",
		"--legacy-name=old",
		"example.org/lib/foo"
	]));
	let vendor = project.join("vendor");
	assert!(!vendor.join("old").exists());
	assert_eq!(read_json(project, LOCK)["dependencies"][0]["single"], true);
	let original = "local dep = import \"old/a.libsonnet\";\nimportstr 'old/data.txt'\n";
	let source = project.join("main.jsonnet");
	let vendored = vendor.join("test.jsonnet");
	for file in [&source, &vendored] {
		fs::write(file, original).unwrap();
	}
	assert!(cli(&["rewrite"]));
	assert_eq!(fs::read_to_string(vendored).unwrap(), original);
	assert_eq!(
		fs::read_to_string(source).unwrap(),
		"local dep = import \"example.org/lib/foo/a.libsonnet\";\nimportstr 'old/data.txt'\n"
	);
}

fn read_json(project: &Path, file: &str) -> Value {
	serde_json::from_slice(&fs::read(project.join(file)).unwrap()).unwrap()
}

fn bundler(project: &Path, args: &[&str], git: Option<&Path>) -> bool {
	let mut command = Command::new(env!("CARGO_BIN_EXE_rtk"));
	command.current_dir(project).arg("bundler").args(args);
	if let Some(git) = git {
		command
			.env("PATH", git)
			.env("BUNDLER_TEST_PROJECT", project);
	}
	let output = command.output().unwrap();
	eprintln!("{}", String::from_utf8_lossy(&output.stderr));
	output.status.success()
}

fn mock_git(project: &Path) -> std::path::PathBuf {
	let bin = project.join("bin");
	fs::create_dir(&bin).unwrap();
	let git = bin.join("git");
	fs::write(
		&git,
		r#"#!/bin/sh
set -eu
case "$1" in
	init) /bin/mkdir .git ;;
	remote|fetch) ;;
	-c)
		if [ -f "$BUNDLER_TEST_PROJECT/revision" ]; then
			read -r rev < "$BUNDLER_TEST_PROJECT/revision" || :
			printf '%s' "$rev" > main.libsonnet
		else
			printf first > main.libsonnet
		fi ;;
	rev-parse)
		if [ -f "$BUNDLER_TEST_PROJECT/revision" ]; then
			printf '%040d\n' 2
		else
			printf '1111111111111111111111111111111111111111\n'
		fi ;;
	*) exit 1 ;;
esac
"#,
	)
	.unwrap();
	fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).unwrap();
	bin
}

#[test]
fn preserves_a_v0_manifest_until_install_changes_it() {
	let project = tempfile::tempdir().unwrap();
	let project = project.path();
	let cli = |args: &[&str]| bundler(project, args, None);
	fs::create_dir(project.join("local")).unwrap();
	fs::create_dir(project.join("other")).unwrap();
	let original = r#"{"dependencies":[{"name":"old","source":{"local":{"directory":"./local"}},"version":""}]}"#;
	fs::write(project.join(MANIFEST), original).unwrap();
	assert!(cli(&["install"]));
	assert_eq!(
		fs::read_to_string(project.join(MANIFEST)).unwrap(),
		original
	);
	assert_eq!(read_json(project, LOCK)["dependencies"][0]["name"], "old");
	assert!(cli(&["install", "./other"]));
	let manifest = read_json(project, MANIFEST);
	assert_eq!(manifest["version"], 1);
	assert_eq!(
		manifest["dependencies"][0]["source"]["local"]["directory"],
		"local"
	);
	assert_eq!(
		manifest["dependencies"][1]["source"]["local"]["directory"],
		"other"
	);
}
