//! Integration tests for the show command.
//!
//! These tests call the actual `show_environment` entrypoint, testing the full
//! show flow from Jsonnet evaluation through to YAML output.

use rtk::commands::show::{show_environment, ShowOpts};

/// Run a show test with custom options.
///
/// Test structure:
/// - `environment/` - Tanka environment directory
///   - `main.jsonnet` - environment producing manifests
///   - `jsonnetfile.json` - marks the project root
/// - `expected.yaml` - expected YAML output
fn run_show_test_with_opts(test_dir: &std::path::Path, opts: ShowOpts) {
	let env_dir = test_dir.join("environment");

	// Capture show output to a string
	let result = show_environment(env_dir.as_path(), rtk_jsonnet::Options::default(), opts);

	let actual = result.expect("show failed");

	// Compare output against expected file
	let expected_path = test_dir.join("expected.yaml");
	let expected = std::fs::read_to_string(&expected_path)
		.unwrap_or_else(|_| panic!("failed to read {}", expected_path.display()));

	assert_eq!(actual, expected, "show output mismatch");
}

/// Run a show test that should fail with a specific error message.
fn run_show_test_expect_error(test_dir: &std::path::Path, opts: ShowOpts, expected_error: &str) {
	let env_dir = test_dir.join("environment");

	let result = show_environment(env_dir.as_path(), rtk_jsonnet::Options::default(), opts);

	let err = result.expect_err("show should have failed");
	let err_msg = err.to_string();
	assert!(
		err_msg.contains(expected_error),
		"expected error to contain '{}', but got: {}",
		expected_error,
		err_msg
	);
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Generate show tests.
	///
	/// Usage:
	/// - `show_test!(test_name)` - run with default ShowOpts
	/// - `show_test!(test_name, { opts })` - run with custom ShowOpts expression
	macro_rules! show_test {
		($name:ident) => {
			show_test!($name, { ShowOpts::default() });
		};
		($name:ident, { $opts:expr }) => {
			#[test]
			fn $name() {
				let test_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
					.join("tests/testdata/show")
					.join(stringify!($name));
				run_show_test_with_opts(&test_dir, $opts);
			}
		};
	}

	// Basic tests
	show_test!(single_configmap);
	show_test!(multiple_manifests);
	show_test!(nested_manifests);
	show_test!(manifest_array);
	show_test!(manifest_list);

	// Environment types
	show_test!(inline_environment);
	show_test!(static_environment);

	// Filtering tests
	show_test!(target_filter, {
		ShowOpts {
			target: vec!["ConfigMap/.*".to_string()],
			..Default::default()
		}
	});

	show_test!(multi_inline_env, {
		ShowOpts {
			name: Some("env-a".to_string()),
			..Default::default()
		}
	});

	// Special cases
	show_test!(inject_labels);
	show_test!(empty_labels_stripped);
}

#[cfg(test)]
mod error_tests {
	use super::*;

	#[test]
	fn test_multiple_inline_envs_requires_name() {
		let test_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
			.join("tests/testdata/show")
			.join("multi_inline_env");

		run_show_test_expect_error(
			&test_dir,
			ShowOpts::default(),
			"found multiple Environments in",
		);
	}

	#[test]
	fn test_name_filter_no_match() {
		let test_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
			.join("tests/testdata/show")
			.join("multi_inline_env");

		run_show_test_expect_error(
			&test_dir,
			ShowOpts {
				name: Some("nonexistent".to_string()),
				..Default::default()
			},
			"no environment found matching name",
		);
	}
}

#[test]
fn inject_label_overrides_rendered_labels_in_show_and_export() {
	use std::{fs, process::Command};

	let temp = tempfile::tempdir().unwrap();
	let project = temp.path();
	fs::write(project.join("jsonnetfile.json"), "{}").unwrap();
	fs::write(
		project.join("spec.json"),
		r#"{
			"apiVersion": "tanka.dev/v1alpha1",
			"kind": "Environment",
			"metadata": { "name": "example" },
			"spec": { "resourceDefaults": { "labels": { "example.com/empty": "default" } } }
		}"#,
	)
	.unwrap();
	fs::write(
		project.join("main.jsonnet"),
		r#"{
		apiVersion: 'v1',
		kind: 'ConfigMap',
		metadata: { name: 'example', labels: { team: 'original', keep: 'existing' } },
	}"#,
	)
	.unwrap();

	let run = |args: &[&str]| {
		Command::new(env!("CARGO_BIN_EXE_rtk"))
			.current_dir(project)
			.args(args)
			.args([
				"--inject-label",
				"team=first",
				"--inject-label",
				"example.com/empty=",
				"--inject-label",
				"team=last",
			])
			.output()
			.unwrap()
	};
	let shown = run(&["show", ".", "--dangerous-allow-redirect"]);
	assert!(
		shown.status.success(),
		"{}",
		String::from_utf8_lossy(&shown.stderr)
	);
	let exported = run(&["export", "out", "."]);
	assert!(
		exported.status.success(),
		"{}",
		String::from_utf8_lossy(&exported.stderr)
	);
	let exported = fs::read(project.join("out/v1.ConfigMap-example.yaml")).unwrap();
	assert_eq!(shown.stdout, exported);

	let manifest: serde_json::Value = serde_saphyr::from_slice(&shown.stdout).unwrap();
	assert_eq!(
		manifest["metadata"]["labels"],
		serde_json::json!({
			"team": "last",
			"keep": "existing",
			"example.com/empty": "",
		})
	);

	for label in [
		"a=b=c",
		"noequals",
		"=value",
		"bad key=v",
		"k=bad value!",
		"Upper.example/key=v",
		&format!("k={}", "a".repeat(64)),
	] {
		let output = Command::new(env!("CARGO_BIN_EXE_rtk"))
			.current_dir(project)
			.args(["show", ".", "--inject-label", label])
			.output()
			.unwrap();
		assert!(!output.status.success(), "{label}");
		assert!(
			String::from_utf8_lossy(&output.stderr).contains("--inject-label"),
			"{label}"
		);
	}
}
