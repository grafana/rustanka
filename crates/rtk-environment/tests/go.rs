//! Environments evaluated by go-jsonnet. Only built with the `go-jsonnet`
//! feature, where the interpreter is built in and these always run.
#![cfg(feature = "go-jsonnet")]

use std::fs;
use std::path::Path;

use rtk_environments::Engine;
use rtk_jsonnet::Options;
use rtk_spec::canonical::{JsonentImplementationOrConfig, JsonnetImplementation};

fn go_engine() -> Engine {
	let mut options = Options::default();
	options.rc.spec.jsonnet_implementation = Some(
		JsonentImplementationOrConfig::JsonnetImplementation(JsonnetImplementation::GoJsonnet),
	);
	Engine::new(rtk_jsonnet::Engine::new(options))
}

/// A project with one static environment, `environments/dev`.
fn static_project(root: &Path, main: &str) -> std::path::PathBuf {
	let environment = root.join("environments/dev");
	fs::create_dir_all(&environment).unwrap();
	fs::write(root.join("jsonnetfile.json"), "{}").unwrap();
	fs::write(
		environment.join("spec.json"),
		r#"{"apiVersion":"tanka.dev/v1alpha1","kind":"Environment","metadata":{"name":"dev"},"spec":{"namespace":"dev-namespace"}}"#,
	)
	.unwrap();
	fs::write(environment.join("main.jsonnet"), main).unwrap();
	environment
}

#[test]
fn a_static_environment_reads_itself_through_import_tk() {
	let directory = tempfile::tempdir().unwrap();
	let environment = static_project(
		directory.path(),
		r"local tk = import 'tk';
		{
			apiVersion: 'v1', kind: 'ConfigMap',
			metadata: { name: 'demo', namespace: tk.env.spec.namespace },
			data: { environment: tk.env.metadata.name },
		}",
	);
	let engine = go_engine();
	let loaded = engine.load_single(&environment, None).unwrap();
	let manifests = engine.manifests(&loaded, &[]).unwrap();
	assert_eq!(manifests.len(), 1);
	assert_eq!(manifests[0]["metadata"]["namespace"], "dev-namespace");
	// Named after where it lives, as tk names a static environment.
	assert_eq!(manifests[0]["data"]["environment"], "environments/dev");
}

/// The project's `lib` is searched before its `vendor`, as by every other
/// interpreter. go-jsonnet searches the path it was given last first, so this
/// is what breaks if the paths are handed to it in the wrong order.
#[test]
fn go_jsonnet_resolves_imports_in_tks_order() {
	let directory = tempfile::tempdir().unwrap();
	for source in ["lib", "vendor"] {
		fs::create_dir(directory.path().join(source)).unwrap();
		fs::write(
			directory.path().join(source).join("x.libsonnet"),
			format!("'{source}'"),
		)
		.unwrap();
	}
	fs::write(
		directory.path().join("vendor/only-vendored.libsonnet"),
		"'vendor'",
	)
	.unwrap();
	let environment = static_project(
		directory.path(),
		r"{
			apiVersion: 'v1', kind: 'ConfigMap', metadata: { name: 'demo' },
			data: { both: import 'x.libsonnet', vendored: import 'only-vendored.libsonnet' },
		}",
	);
	let engine = go_engine();
	let loaded = engine.load_single(&environment, None).unwrap();
	let manifests = engine.manifests(&loaded, &[]).unwrap();
	assert_eq!(manifests[0]["data"]["both"], "lib");
	assert_eq!(manifests[0]["data"]["vendored"], "vendor");
}

/// An inline environment cannot be handed its own spec, so the variable is
/// bound to an error, as tk binds it. go-jsonnet evaluates external code
/// lazily, so it only fires for an environment that reads it.
#[test]
fn an_inline_environments_spec_is_an_error_only_when_read() {
	let inline = |data: &str| {
		format!(
			r"{{
				apiVersion: 'tanka.dev/v1alpha1', kind: 'Environment',
				metadata: {{ name: 'inline' }}, spec: {{ namespace: 'inline' }},
				data: {{ config: {{ apiVersion: 'v1', kind: 'ConfigMap', metadata: {{ name: 'demo' }}, data: {data} }} }},
			}}"
		)
	};

	let directory = tempfile::tempdir().unwrap();
	fs::write(directory.path().join("jsonnetfile.json"), "{}").unwrap();
	let environment = directory.path().join("environments/inline");
	fs::create_dir_all(&environment).unwrap();

	fs::write(
		environment.join("main.jsonnet"),
		inline("{ value: 'unread' }"),
	)
	.unwrap();
	let engine = go_engine();
	let loaded = engine.load_single(&environment, None).unwrap();
	let manifests = engine.manifests(&loaded, &[]).unwrap();
	assert_eq!(manifests[0]["data"]["value"], "unread");

	fs::write(
		environment.join("main.jsonnet"),
		format!(
			"local tk = import 'tk';\n{}",
			inline("{ value: tk.env.spec.namespace }")
		),
	)
	.unwrap();
	let error = go_engine()
		.load_single(&environment, None)
		.expect_err("reading it fails")
		.to_string();
	assert!(
		error.contains(
			"RUNTIME ERROR: Using tk.env and std.extVar('tanka.dev/environment') is only \
			 supported for static environments."
		),
		"{error}"
	);
}

/// An environment asking for go-jsonnet gets it with nothing else configured.
#[test]
fn an_environment_can_ask_for_go_jsonnet_itself() {
	let directory = tempfile::tempdir().unwrap();
	fs::write(directory.path().join("jsonnetfile.json"), "{}").unwrap();
	let environment = directory.path().join("environments/inline");
	fs::create_dir_all(&environment).unwrap();
	fs::write(
		environment.join("main.jsonnet"),
		r"{
			apiVersion: 'tanka.dev/v1alpha1', kind: 'Environment',
			metadata: { name: 'inline' },
			spec: { namespace: 'inline', exportJsonnetImplementation: 'go' },
			data: { config: {
				apiVersion: 'v1', kind: 'ConfigMap', metadata: { name: 'demo' },
				data: { float: std.toString(0.6), hasNatives: std.native('sha256') != null },
			} },
		}",
	)
	.unwrap();
	let engine = Engine::new(rtk_jsonnet::Engine::new(Options::default()));
	let loaded = engine.load_single(&environment, None).unwrap();
	let manifests = engine.manifests(&loaded, &[]).unwrap();
	// go-jsonnet's formatting, and Tanka's native functions.
	assert_eq!(manifests[0]["data"]["float"], "0.59999999999999998");
	assert_eq!(manifests[0]["data"]["hasNatives"], true);
}

/// Discovery evaluates an inline entrypoint through a snippet, which
/// go-jsonnet names after the environment's base directory, as tk's does:
/// `tk env list` reports a syntax error in the entrypoint with frames such as
/// `<root>/environments/broken:1:16-186 thunk from <$>`.
#[test]
fn discovery_names_the_snippet_after_the_environment() {
	let directory = tempfile::tempdir().unwrap();
	fs::write(directory.path().join("jsonnetfile.json"), "{}").unwrap();
	let environment = directory.path().join("environments/broken");
	fs::create_dir_all(&environment).unwrap();
	fs::write(environment.join("main.jsonnet"), "{ a: }").unwrap();

	let error = go_engine()
		.load_single(&environment, None)
		.expect_err("a syntax error")
		.to_string();
	let base = environment.display().to_string();
	assert!(
		error.contains(&format!(
			"RUNTIME ERROR: {base}/main.jsonnet:1:6-7 Unexpected: \"}}\" while parsing terminal\n\t{base}:1:"
		)),
		"{error}"
	);
	assert!(!error.contains("<anonymous>:"), "{error}");
}

/// An inline environment labelled from `(import 'tk').env`. Discovery has to
/// read the label, so it is where this fails.
const INLINE_LABELLED_FROM_TK: &str = r"local tk = import 'tk';
{
	apiVersion: 'tanka.dev/v1alpha1',
	kind: 'Environment',
	metadata: { name: 'inline', labels: { reads: tk.env.metadata.name } },
	spec: { namespace: 'inline' },
	data: {},
}";

/// Discovery binds what `import 'tk'` reads for an inline environment, as
/// loading does and as tk's `InlineLoader.Eval` does for `Peek` and `List`:
/// `tk env list` explains the failure rather than naming an undefined variable,
/// and still does when the command line binds the variable itself.
#[test]
fn discovery_explains_an_inline_environment_reading_import_tk() {
	let directory = tempfile::tempdir().unwrap();
	fs::write(directory.path().join("jsonnetfile.json"), "{}").unwrap();
	let environment = directory.path().join("environments/inline");
	fs::create_dir_all(&environment).unwrap();
	fs::write(environment.join("main.jsonnet"), INLINE_LABELLED_FROM_TK).unwrap();

	let mut overridden = Options::default();
	overridden.rc.spec.jsonnet_implementation = Some(
		JsonentImplementationOrConfig::JsonnetImplementation(JsonnetImplementation::GoJsonnet),
	);
	overridden.ext_code.insert(
		"tanka.dev/environment".into(),
		"{ metadata: { name: 'user' } }".into(),
	);

	for engine in [
		go_engine(),
		Engine::new(rtk_jsonnet::Engine::new(overridden)),
	] {
		let error = engine
			.discover_all(vec![environment.clone()])
			.expect_err("an inline environment cannot read its spec")
			.to_string();
		assert!(
			error.contains(
				"RUNTIME ERROR: Using tk.env and std.extVar('tanka.dev/environment') is only \
				 supported for static environments."
			),
			"{error}"
		);
	}
}
