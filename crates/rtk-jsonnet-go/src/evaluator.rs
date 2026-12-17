use std::convert::Infallible;
use std::fmt;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::rc::Rc as Shared;

use rtk_jsonnet_core as core;
use rtk_jsonnet_core::FlagsExt;
use rtk_spec::canonical::{
	EnvironmentSpec, JsonentImplementationOrConfig, JsonnetImplementation, Rc,
};
use serde::Serialize;

use crate::value::{Arguments, Value};
use crate::{Error, Implementation, ffi};

#[derive(Clone, Debug, thiserror::Error)]
#[error("{0}")]
pub struct EvaluatorError(pub String);

impl From<Error> for EvaluatorError {
	fn from(error: Error) -> Self {
		Self(error.to_string())
	}
}

impl From<serde_json::Error> for EvaluatorError {
	fn from(error: serde_json::Error) -> Self {
		Self(error.to_string())
	}
}

impl serde::de::Error for EvaluatorError {
	fn custom<T: fmt::Display>(message: T) -> Self {
		Self(message.to_string())
	}
}

impl core::EvaluatorError for EvaluatorError {
	type Evaluator = Evaluator;

	fn custom<T: fmt::Display>(message: T) -> Self {
		Self(message.to_string())
	}
}

impl From<EvaluatorError> for Error {
	fn from(error: EvaluatorError) -> Self {
		Error::Evaluation(error.0)
	}
}

#[derive(Debug, thiserror::Error)]
#[error("unsupported go-jsonnet flag: {0}")]
pub struct FlagError(String);

/// go-jsonnet takes no flags, so none can be constructed.
#[derive(Debug)]
pub struct Flag;

impl core::Flag for Flag {
	type Implementation = Implementation;
	type Key = String;
	type Value = String;
	type Error = FlagError;

	fn new(key: String, _: String) -> Result<Self, FlagError> {
		Err(FlagError(key))
	}
}

impl From<Infallible> for FlagError {
	fn from(never: Infallible) -> Self {
		match never {}
	}
}

impl From<FlagError> for Error {
	fn from(error: FlagError) -> Self {
		Error::Internal(error.to_string())
	}
}

impl core::Implementation for Implementation {
	type Evaluator = Evaluator;
	type Flag = Flag;
	type Error = Error;
	type InitializationError = Error;

	fn new(mut flags: impl Iterator<Item = Flag>) -> Result<Self, Error> {
		// A flag is only constructible by failing, so there is never one here.
		if flags.next().is_some() {
			return Err(Error::Internal("unsupported go-jsonnet flag".into()));
		}
		Implementation::new()
	}
}

/// How a binding reaches go-jsonnet.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
enum BindingKind {
	ExtVar,
	ExtCode,
	TlaVar,
	TlaCode,
}

#[derive(Clone, Debug, Serialize)]
struct Binding {
	kind: BindingKind,
	name: String,
	value: String,
}

type NativeCall = dyn Fn(&Evaluator, Arguments) -> Result<Value, EvaluatorError>;

/// One of rtk's native functions, registered with every evaluation.
// Only ever called back by Go, which a build without the feature lacks.
#[cfg_attr(not(feature = "go-jsonnet"), allow(dead_code))]
struct Native {
	name: String,
	parameters: Vec<String>,
	call: Box<NativeCall>,
}

impl fmt::Debug for Native {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		formatter
			.debug_struct("Native")
			.field("name", &self.name)
			.field("parameters", &self.parameters)
			.finish_non_exhaustive()
	}
}

/// How a native function is announced to Go: its id is its index in
/// [`Evaluator::natives`], which is all a call back needs to find it.
#[derive(Serialize)]
struct NativeDeclaration<'a> {
	name: &'a str,
	params: &'a [String],
	id: u64,
}

/// What is evaluated: a file, or a snippet with no file of its own.
enum Entrypoint<'a> {
	File(&'a Path),
	/// The code, and what diagnostics call it.
	Snippet {
		filename: SnippetFilename<'a>,
		code: &'a str,
	},
}

/// What a snippet is called in go-jsonnet's diagnostics.
enum SnippetFilename<'a> {
	/// `<anonymous>`, for a snippet the caller did not name, which is what
	/// the other embedded implementations call every snippet.
	Anonymous,
	/// The name the caller gave, as Tanka's goimpl names each snippet after
	/// the environment's base directory.
	Named(&'a Path),
}

impl<'a> SnippetFilename<'a> {
	fn as_str(&self) -> Result<&'a str, Error> {
		match self {
			SnippetFilename::Anonymous => Ok("<anonymous>"),
			SnippetFilename::Named(path) => Evaluator::utf8(path, "the snippet's name"),
		}
	}
}

/// The request document `go/main.go` reads.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Request<'a> {
	import_paths: Vec<&'a str>,
	bindings: &'a [Binding],
	natives: Vec<NativeDeclaration<'a>>,
	max_stack: usize,
	#[serde(skip_serializing_if = "Option::is_none")]
	file: Option<&'a str>,
	#[serde(skip_serializing_if = "Option::is_none")]
	snippet: Option<Snippet<'a>>,
}

#[derive(Serialize)]
struct Snippet<'a> {
	filename: &'a str,
	code: &'a str,
}

/// Configuration for one evaluation; the Go VM itself only exists during
/// [`Evaluator::evaluate`].
#[derive(Clone, Debug)]
pub struct Evaluator {
	import_paths: Vec<PathBuf>,
	/// In the order they were given, across all four kinds. go-jsonnet keeps
	/// external variables and external code in one namespace (and both kinds
	/// of top-level argument in another), so the last binding of a name wins
	/// whatever its kind, exactly as it would calling the VM directly.
	bindings: Vec<Binding>,
	/// Only applied when positive, as Tanka's `MakeRawVM` does, so that unset
	/// and zero both leave go-jsonnet's default of 500.
	max_stack: Option<usize>,
	natives: Vec<Shared<Native>>,
	/// `disableNativeFunctions`, as the project's configuration last said.
	disable_natives: bool,
}

/// The evaluator a native function is called with, and the functions the
/// callback can reach, for the length of one evaluation.
// Only ever called back by Go, which a build without the feature lacks.
#[cfg_attr(not(feature = "go-jsonnet"), allow(dead_code))]
struct NativeCalls<'a> {
	evaluator: &'a Evaluator,
}

impl NativeCalls<'_> {
	#[cfg_attr(not(feature = "go-jsonnet"), allow(dead_code))]
	fn call(&self, native: &Native, arguments: &[u8]) -> Result<Vec<u8>, String> {
		let arguments: Vec<serde_json::Value> = rtk_jsonnet_eager::parse_json(arguments)
			.map_err(|error| format!("reading the arguments of {}: {error}", native.name))?;
		let arguments = Arguments::new(arguments.into_iter().map(Value::new).collect());
		let value = (native.call)(self.evaluator, arguments).map_err(|error| error.0)?;
		serde_json::to_vec(value.json())
			.map_err(|error| format!("writing the result of {}: {error}", native.name))
	}
}

impl ffi::Natives for NativeCalls<'_> {
	fn call(&self, id: u64, arguments: &[u8]) -> Result<Vec<u8>, String> {
		let native = usize::try_from(id)
			.ok()
			.and_then(|id| self.evaluator.natives.get(id))
			.ok_or_else(|| format!("no native function has id {id}"))?;
		// Caught here as well as at the boundary, to say which one it was.
		panic::catch_unwind(AssertUnwindSafe(|| self.call(native, arguments))).unwrap_or_else(
			|payload| {
				let reason = payload
					.downcast_ref::<&str>()
					.copied()
					.or_else(|| payload.downcast_ref::<String>().map(String::as_str))
					.unwrap_or("no message");
				Err(format!(
					"native function {} panicked: {reason}",
					native.name
				))
			},
		)
	}
}

impl core::Context for Evaluator {
	type Evaluator = Self;
}

impl Evaluator {
	/// Whether flags configured with `implementation` are addressed to this one.
	///
	/// A project or environment may configure another implementation's flags
	/// and still be evaluated here, when something more specific chose
	/// go-jsonnet. Those flags are not this implementation's to refuse.
	fn configures_go(implementation: Option<&JsonentImplementationOrConfig>) -> bool {
		implementation.is_some_and(|implementation| {
			matches!(
				implementation.implementation(),
				JsonnetImplementation::GoJsonnet
			)
		})
	}

	fn bind(&mut self, kind: BindingKind, name: &str, value: &str) -> &mut Self {
		self.bindings.push(Binding {
			kind,
			name: name.into(),
			value: value.into(),
		});
		self
	}

	fn utf8<'a>(path: &'a Path, what: &'static str) -> Result<&'a str, Error> {
		path.to_str().ok_or(Error::NotUtf8 { what })
	}

	fn request(&self, entrypoint: &Entrypoint<'_>) -> Result<Vec<u8>, Error> {
		// `import_paths` is in order of precedence, first wins. go-jsonnet's
		// FileImporter searches its JPaths last first, so they are handed over
		// reversed — which also makes them exactly the slice Tanka builds.
		let import_paths = self
			.import_paths
			.iter()
			.rev()
			.map(|path| Self::utf8(path, "an import path"))
			.collect::<Result<_, _>>()?;
		let (file, snippet) = match entrypoint {
			Entrypoint::File(path) => (Some(Self::utf8(path, "the entrypoint")?), None),
			Entrypoint::Snippet { filename, code } => (
				None,
				Some(Snippet {
					filename: filename.as_str()?,
					code,
				}),
			),
		};
		let natives = if self.disable_natives {
			Vec::new()
		} else {
			self.natives
				.iter()
				.zip(0..)
				.map(|(native, id)| NativeDeclaration {
					name: &native.name,
					params: &native.parameters,
					id,
				})
				.collect()
		};
		let request = Request {
			import_paths,
			bindings: &self.bindings,
			natives,
			max_stack: self.max_stack.unwrap_or(0),
			file,
			snippet,
		};
		Ok(serde_json::to_vec(&request)?)
	}

	fn evaluate(self, entrypoint: Entrypoint<'_>) -> Result<(Self, Value), EvaluatorError> {
		let request = self.request(&entrypoint)?;
		let output = ffi::evaluate(&request, &NativeCalls { evaluator: &self })?;
		let value = rtk_jsonnet_eager::parse_json(output.as_bytes()).map_err(Error::Output)?;
		Ok((self, Value::new(value)))
	}
}

impl core::Evaluator for Evaluator {
	type Implementation = Implementation;
	type Arguments = crate::value::Arguments;
	type Context = Self;
	type Error = EvaluatorError;
	type Value = Value;

	fn new(_: &Implementation) -> Self {
		Self {
			import_paths: Vec::new(),
			bindings: Vec::new(),
			max_stack: None,
			natives: Vec::new(),
			disable_natives: false,
		}
	}

	fn with_rc(&mut self, rc: Rc) -> Result<&mut Self, EvaluatorError> {
		if Self::configures_go(rc.spec.jsonnet_implementation.as_ref()) {
			let _ = rc
				.flags::<Flag>()
				.map_err(|error| EvaluatorError(error.to_string()))?;
		}
		if let Some(depth) = rc.spec.max_stack_depth {
			self.max_stack = Some(depth);
		}
		self.disable_natives = rc.spec.disable_native_functions;
		Ok(self)
	}

	/// Nothing an environment asks for changes how go-jsonnet evaluates it.
	/// In particular an environment asking for a jrsonnet binary does not get
	/// jrsonnet's formatting, which only jrsonnet can give it, just as under
	/// the reference interpreter. That it loses Tanka's native functions is the
	/// engine's to decide, and it decides alike for every implementation.
	fn with_environment(
		&mut self,
		environment: &EnvironmentSpec,
	) -> Result<&mut Self, EvaluatorError> {
		if Self::configures_go(environment.export_jsonnet_implementation.as_ref()) {
			let _ = environment
				.flags::<Flag>()
				.map_err(|error| EvaluatorError(error.to_string()))?;
		}
		Ok(self)
	}

	fn with_import_paths(&mut self, paths: Vec<PathBuf>) -> Result<&mut Self, EvaluatorError> {
		self.import_paths = paths;
		Ok(self)
	}

	fn with_plugin<P: core::Plugin<Self>>(
		&mut self,
		plugin: P,
	) -> Result<&mut Self, EvaluatorError> {
		plugin.install(self)?;
		Ok(self)
	}

	fn with_external_code(&mut self, key: &str, value: &str) -> Result<&mut Self, EvaluatorError> {
		Ok(self.bind(BindingKind::ExtCode, key, value))
	}

	fn with_external_variable(
		&mut self,
		key: &str,
		value: &str,
	) -> Result<&mut Self, EvaluatorError> {
		Ok(self.bind(BindingKind::ExtVar, key, value))
	}

	/// Registered with go-jsonnet as a `NativeFunction`, which hands it fully
	/// evaluated arguments, arrays and objects included, by position or by
	/// name. go-jsonnet has no optional parameters, so neither may it.
	fn with_native_function<F: 'static + core::Function<Self>>(
		&mut self,
		key: &str,
		function: F,
	) -> Result<&mut Self, EvaluatorError> {
		let (total, optional) = function.argv();
		if optional.unwrap_or(0) > 0 {
			return Err(EvaluatorError(format!(
				"cannot register native function {key:?}: go-jsonnet has no optional parameters"
			)));
		}
		let parameters = match function.parameter_names() {
			Some(names) if names.len() != total => {
				return Err(EvaluatorError(format!(
					"cannot register native function {key:?}: {} parameter names for {total} \
					 parameters",
					names.len()
				)));
			}
			Some(names) => names.iter().map(|&name| name.to_owned()).collect(),
			None => (0..total).map(|index| format!("arg{index}")).collect(),
		};
		self.natives.push(Shared::new(Native {
			name: key.into(),
			parameters,
			call: Box::new(move |evaluator, arguments| function.call(evaluator, arguments)),
		}));
		Ok(self)
	}

	/// Never: Tanka has no `rtkMemoize`, and go-jsonnet forces a native
	/// function's arguments before the call, so the value it exists to avoid
	/// computing would be computed anyway.
	fn with_rtk_memoize(&mut self) -> Result<&mut Self, EvaluatorError> {
		Err(EvaluatorError(
			"rtkMemoize is not available with go-jsonnet".into(),
		))
	}

	fn with_top_level_argument(
		&mut self,
		key: &str,
		value: &str,
	) -> Result<&mut Self, EvaluatorError> {
		Ok(self.bind(BindingKind::TlaVar, key, value))
	}

	fn with_top_level_code(&mut self, key: &str, value: &str) -> Result<&mut Self, EvaluatorError> {
		Ok(self.bind(BindingKind::TlaCode, key, value))
	}

	fn evaluate_file<P: AsRef<Path> + fmt::Debug>(
		self,
		path: P,
	) -> Result<(Self, Value), EvaluatorError> {
		self.evaluate(Entrypoint::File(path.as_ref()))
	}

	fn evaluate_snippet<S: AsRef<str> + fmt::Debug>(
		self,
		snippet: S,
	) -> Result<(Self, Value), EvaluatorError> {
		self.evaluate(Entrypoint::Snippet {
			filename: SnippetFilename::Anonymous,
			code: snippet.as_ref(),
		})
	}

	fn evaluate_named_snippet<S: AsRef<str> + fmt::Debug>(
		self,
		filename: &Path,
		snippet: S,
	) -> Result<(Self, Value), EvaluatorError> {
		self.evaluate(Entrypoint::Snippet {
			filename: SnippetFilename::Named(filename),
			code: snippet.as_ref(),
		})
	}
}

#[cfg(all(test, not(feature = "go-jsonnet")))]
mod unlinked_tests {
	use crate::{Error, Implementation};

	#[test]
	fn a_build_without_the_feature_says_how_to_get_it() {
		assert!(!Implementation::available());
		let error = Implementation::new().expect_err("go-jsonnet is not linked");
		assert!(matches!(error, Error::Unavailable));
		assert!(
			error.to_string().contains("--features go-jsonnet"),
			"{error}"
		);
	}
}

#[cfg(all(test, feature = "go-jsonnet"))]
mod tests {
	use std::fs;

	use rtk_jsonnet_core::{Array as _, Context as _, Evaluator as _, Object as _, Value as _};
	use serde::{Deserialize, Serialize};
	use serde_json::json;

	use super::*;

	fn evaluator() -> Evaluator {
		let implementation = Implementation::new().expect("go-jsonnet is built in");
		core::Implementation::create_evaluator(&implementation)
	}

	fn evaluate(snippet: &str) -> serde_json::Value {
		evaluator()
			.evaluate_snippet(snippet)
			.unwrap_or_else(|error| panic!("{snippet}: {error}"))
			.1
			.into_json()
	}

	#[test]
	fn the_linked_go_jsonnet_is_the_one_tanka_uses() {
		assert!(Implementation::available());
		assert_eq!(crate::ffi::version().unwrap(), crate::VERSION);
	}

	#[test]
	fn a_request_go_cannot_read_is_rtks_failure_not_the_jsonnets() {
		struct Unreachable;
		impl crate::ffi::Natives for Unreachable {
			fn call(&self, _: u64, _: &[u8]) -> Result<Vec<u8>, String> {
				unreachable!()
			}
		}
		let error = crate::ffi::evaluate(b"not a request", &Unreachable).expect_err("unreadable");
		assert!(matches!(error, Error::Internal(_)), "{error}");
		assert!(
			error
				.to_string()
				.starts_with("go-jsonnet glue: reading the request"),
			"{error}"
		);
	}

	#[test]
	fn evaluates_scalars() {
		assert_eq!(evaluate("1 + 2"), json!(3));
		assert_eq!(evaluate("'a' + 'b'"), json!("ab"));
		assert_eq!(evaluate("null"), json!(null));
		assert_eq!(evaluate("!false"), json!(true));
	}

	#[test]
	fn evaluates_objects_eagerly_and_without_hidden_fields() {
		let (_, value) = evaluator()
			.evaluate_snippet("{ b: [1, 'two'], a: { nested: true }, hidden:: 3 }")
			.unwrap();
		let object = value.as_object().unwrap();
		assert!(object.has("a", core::Hidden::Skip).unwrap());
		assert!(!object.has("hidden", core::Hidden::Include).unwrap());
		let b = object.get_or_bail("b", core::Hidden::Skip).unwrap();
		assert_eq!(b.as_array().unwrap().len(), 2);
		assert_eq!(
			b.as_array().unwrap().get(1).unwrap().unwrap().as_str(),
			Some("two".into())
		);
		// go-jsonnet sorts fields when it manifests them.
		assert_eq!(
			value.manifest().unwrap(),
			r#"{"a":{"nested":true},"b":[1,"two"]}"#
		);

		let error = evaluator()
			.evaluate_snippet("{ good: 1, bad: error 'forced' }")
			.expect_err("every visible field is forced");
		assert!(error.to_string().contains("forced"), "{error}");
	}

	#[test]
	fn errors_are_go_jsonnets_own_report_verbatim() {
		let directory = tempfile::tempdir().unwrap();
		let library = directory.path().join("lib.libsonnet");
		fs::write(&library, "{ fail(why):: error 'boom: ' + why }").unwrap();
		let main = directory.path().join("main.jsonnet");
		fs::write(&main, "(import 'lib.libsonnet').fail('because')").unwrap();

		let error = Error::from(evaluator().evaluate_file(&main).expect_err("an error"));
		let expected = format!(
			"RUNTIME ERROR: boom: because\n\
			 \t{library}:1:15-35\tfunction <anonymous>\n\
			 \t{main}:1:1-41\t$\n\
			 \tDuring evaluation\t\n",
			library = library.display(),
			main = main.display(),
		);
		assert_eq!(error.to_string(), expected);
	}

	#[test]
	fn a_static_error_is_reported_too() {
		let error = evaluator()
			.evaluate_snippet("{ a: }")
			.expect_err("a syntax error");
		assert_eq!(
			error.to_string(),
			"<anonymous>:1:6-7 Unexpected: \"}\" while parsing terminal\n\n{ a: }\n\n"
		);
	}

	/// Tanka names each snippet after the environment's base directory, which
	/// is a directory rather than a file and need not exist for go-jsonnet.
	const SNIPPET_NAME: &str = "/projects/demo/environments/dev";

	#[test]
	fn a_named_snippet_is_named_in_a_runtime_error() {
		let error = evaluator()
			.evaluate_named_snippet(Path::new(SNIPPET_NAME), "error 'boom'")
			.expect_err("an error");
		assert_eq!(
			error.to_string(),
			format!("RUNTIME ERROR: boom\n\t{SNIPPET_NAME}:1:1-13\t$\n\tDuring evaluation\t\n")
		);
	}

	#[test]
	fn a_named_snippet_is_named_in_a_static_error() {
		let error = evaluator()
			.evaluate_named_snippet(Path::new(SNIPPET_NAME), "{ a: }")
			.expect_err("a syntax error");
		assert_eq!(
			error.to_string(),
			format!(
				"{SNIPPET_NAME}:1:6-7 Unexpected: \"}}\" while parsing terminal\n\n{{ a: }}\n\n"
			)
		);
	}

	#[test]
	fn evaluates_files_relative_to_themselves() {
		let directory = tempfile::tempdir().unwrap();
		fs::write(directory.path().join("sibling.libsonnet"), "{ answer: 42 }").unwrap();
		let main = directory.path().join("main.jsonnet");
		fs::write(
			&main,
			"(import 'sibling.libsonnet') + { file: std.thisFile }",
		)
		.unwrap();

		let (_, value) = evaluator().evaluate_file(&main).unwrap();
		assert_eq!(
			value.into_json(),
			json!({ "answer": 42, "file": main.to_str().unwrap() })
		);
	}

	#[test]
	fn a_snippet_can_import_an_entrypoint_by_its_absolute_path() {
		let directory = tempfile::tempdir().unwrap();
		let main = directory.path().join("main.jsonnet");
		fs::write(&main, "{ from: 'main' }").unwrap();
		let snippet = format!(
			"local main = import {}; main.from",
			serde_json::to_string(main.to_str().unwrap()).unwrap()
		);
		assert_eq!(evaluate(&snippet), json!("main"));
	}

	/// rtk's import paths are first-wins; go-jsonnet searches its own last
	/// first. Getting the hand-over wrong swaps `lib/` and `vendor/` silently.
	#[test]
	fn the_first_import_path_wins() {
		let directory = tempfile::tempdir().unwrap();
		let paths = ["lib", "vendor", "third"].map(|name| {
			let path = directory.path().join(name);
			fs::create_dir(&path).unwrap();
			fs::write(path.join("x.libsonnet"), format!("'{name}'")).unwrap();
			path
		});
		let mut evaluator = evaluator();
		evaluator.with_import_paths(paths.to_vec()).unwrap();
		let (_, value) = evaluator
			.clone()
			.evaluate_snippet("import 'x.libsonnet'")
			.unwrap();
		assert_eq!(value.as_str().as_deref(), Some("lib"));

		// A path further down is still searched when the first has nothing.
		fs::remove_file(paths[0].join("x.libsonnet")).unwrap();
		let (_, value) = evaluator.evaluate_snippet("import 'x.libsonnet'").unwrap();
		assert_eq!(value.as_str().as_deref(), Some("vendor"));
	}

	#[test]
	fn the_importing_files_directory_beats_every_import_path() {
		let directory = tempfile::tempdir().unwrap();
		let environment = directory.path().join("environment");
		let lib = directory.path().join("lib");
		for (path, name) in [(&environment, "environment"), (&lib, "lib")] {
			fs::create_dir(path).unwrap();
			fs::write(path.join("x.libsonnet"), format!("'{name}'")).unwrap();
		}
		let main = environment.join("main.jsonnet");
		fs::write(&main, "import 'x.libsonnet'").unwrap();
		let mut evaluator = evaluator();
		evaluator.with_import_paths(vec![lib]).unwrap();
		let (_, value) = evaluator.evaluate_file(&main).unwrap();
		assert_eq!(value.as_str().as_deref(), Some("environment"));
	}

	#[test]
	fn binds_all_four_kinds() {
		let mut evaluator = evaluator();
		evaluator
			.with_external_variable("variable", "a string")
			.unwrap()
			.with_external_code("code", "{ computed: 1 + 1 }")
			.unwrap()
			.with_top_level_argument("argument", "also a string")
			.unwrap()
			.with_top_level_code("tlaCode", "[1, 2]")
			.unwrap();
		let (_, value) = evaluator
			.evaluate_snippet(
				"function(argument, tlaCode) {
					variable: std.extVar('variable'),
					code: std.extVar('code'),
					argument: argument,
					tlaCode: tlaCode,
				}",
			)
			.unwrap();
		assert_eq!(
			value.into_json(),
			json!({
				"argument": "also a string",
				"code": { "computed": 2 },
				"tlaCode": [1, 2],
				"variable": "a string",
			})
		);
	}

	/// External variables and external code share a namespace, as do the two
	/// kinds of top-level argument, so the order bindings were given in is the
	/// order they are applied in.
	#[test]
	fn the_last_binding_of_a_name_wins_whatever_its_kind() {
		let mut evaluator = evaluator();
		evaluator
			.with_external_code("name", "'code'")
			.unwrap()
			.with_external_variable("name", "variable")
			.unwrap()
			.with_top_level_code("argument", "'code'")
			.unwrap()
			.with_top_level_argument("argument", "argument")
			.unwrap();
		let (_, value) = evaluator
			.clone()
			.evaluate_snippet("function(argument) [std.extVar('name'), argument]")
			.unwrap();
		assert_eq!(value.into_json(), json!(["variable", "argument"]));

		evaluator
			.with_external_code("name", "1 + 1")
			.unwrap()
			.with_top_level_code("argument", "2 + 2")
			.unwrap();
		let (_, value) = evaluator
			.evaluate_snippet("function(argument) [std.extVar('name'), argument]")
			.unwrap();
		assert_eq!(value.into_json(), json!([2, 4]));
	}

	#[test]
	fn external_code_is_lazy() {
		let mut evaluator = evaluator();
		evaluator
			.with_external_code("unread", "error 'must not be evaluated'")
			.unwrap();
		assert_eq!(
			evaluator.evaluate_snippet("'fine'").unwrap().1.into_json(),
			json!("fine")
		);
	}

	fn recurses(max_stack: Option<usize>, depth: usize) -> bool {
		let mut evaluator = evaluator();
		if let Some(max_stack) = max_stack {
			let mut rc = Rc::default();
			rc.spec.max_stack_depth = Some(max_stack);
			evaluator.with_rc(rc).unwrap();
		}
		evaluator
			.evaluate_snippet(format!(
				"local f(n) = if n == 0 then 0 else f(n - 1) + 1; f({depth})"
			))
			.is_ok()
	}

	#[test]
	fn the_stack_is_500_deep_unless_asked_otherwise() {
		// Calibrated against go-jsonnet itself, where this recursion fails two
		// levels short of the configured depth.
		assert!(recurses(None, 490));
		assert!(!recurses(None, 500));
		assert!(recurses(Some(100), 90));
		assert!(!recurses(Some(100), 110));
		assert!(recurses(Some(2000), 1990));
		// Tanka only overrides the depth when it is positive.
		assert!(recurses(Some(0), 490));
		assert!(!recurses(Some(0), 500));
	}

	#[test]
	fn the_tk_import_reads_the_environment_ext_var() {
		let mut evaluator = evaluator();
		evaluator
			.with_external_code(
				"tanka.dev/environment",
				"{ metadata: { name: 'environments/default' } }",
			)
			.unwrap();
		assert_eq!(
			evaluator
				.evaluate_snippet("(import 'tk').env.metadata.name")
				.unwrap()
				.1
				.into_json(),
			json!("environments/default")
		);
	}

	/// The virtual library is consulted before the filesystem, as Tanka's
	/// importer consults it, so a `tk` file on the import path is never read.
	#[test]
	fn the_tk_import_comes_before_the_filesystem() {
		let directory = tempfile::tempdir().unwrap();
		fs::write(directory.path().join("tk"), "'from the filesystem'").unwrap();
		let mut evaluator = evaluator();
		evaluator
			.with_import_paths(vec![directory.path().to_path_buf()])
			.unwrap()
			.with_external_code("tanka.dev/environment", "'from tk'")
			.unwrap();
		let (_, value) = evaluator
			.evaluate_snippet("[(import 'tk').env, std.objectFields(import 'tk')]")
			.unwrap();
		assert_eq!(value.into_json(), json!(["from tk", ["env"]]));
	}

	#[test]
	fn the_tk_import_fails_like_tankas_without_the_ext_var() {
		let error = evaluator()
			.evaluate_snippet("(import 'tk').env")
			.expect_err("tanka.dev/environment is not bound");
		assert!(
			error.to_string().starts_with(
				"RUNTIME ERROR: Undefined external variable: tanka.dev/environment\n\
					 \t<internal>/tk.libsonnet:3:8-43\tobject <anonymous>\n"
			),
			"{error}"
		);
	}

	#[test]
	fn an_unregistered_native_function_is_go_jsonnets_ordinary_error() {
		let error = evaluator()
			.evaluate_snippet("std.native('helmTemplate')('name', 'chart', {})")
			.expect_err("helmTemplate is not registered");
		assert!(
			error
				.to_string()
				.starts_with("RUNTIME ERROR: Unexpected type null, expected function\n"),
			"{error}"
		);
		assert_eq!(evaluate("std.native('helmTemplate') == null"), json!(true));
	}

	/// A native function written as a plain Rust function of its arguments.
	#[derive(Clone, Copy)]
	struct Native {
		parameters: &'static [&'static str],
		call: fn(Vec<serde_json::Value>) -> Result<serde_json::Value, String>,
	}

	impl core::Function<Evaluator> for Native {
		fn argv(&self) -> (usize, Option<usize>) {
			(self.parameters.len(), None)
		}
		fn parameter_names(&self) -> Option<&'static [&'static str]> {
			Some(self.parameters)
		}
		fn call(&self, _: &Evaluator, arguments: Arguments) -> Result<Value, EvaluatorError> {
			let arguments = arguments
				.into_values()
				.into_iter()
				.map(Value::into_json)
				.collect();
			(self.call)(arguments)
				.map(Value::new)
				.map_err(EvaluatorError)
		}
	}

	/// Echoes its arguments back, so that they cross the boundary twice.
	const ECHO: Native = Native {
		parameters: &["first", "second"],
		call: |arguments| Ok(serde_json::Value::Array(arguments)),
	};

	fn with_natives(natives: &[(&str, Native)]) -> Evaluator {
		let mut evaluator = evaluator();
		for &(name, native) in natives {
			evaluator.with_native_function(name, native).unwrap();
		}
		evaluator
	}

	fn evaluate_with(natives: &[(&str, Native)], snippet: &str) -> serde_json::Value {
		with_natives(natives)
			.evaluate_snippet(snippet)
			.unwrap_or_else(|error| panic!("{snippet}: {error}"))
			.1
			.into_json()
	}

	fn error_with(natives: &[(&str, Native)], snippet: &str) -> String {
		with_natives(natives)
			.evaluate_snippet(snippet)
			.expect_err(snippet)
			.to_string()
	}

	#[test]
	fn native_functions_take_arguments_by_position_and_by_name() {
		let natives = [("echo", ECHO)];
		assert_eq!(
			evaluate_with(&natives, "std.native('echo')(1, 'two')"),
			json!([1, "two"])
		);
		assert_eq!(
			evaluate_with(&natives, "std.native('echo')(second='two', first=1)"),
			json!([1, "two"])
		);
		assert_eq!(
			evaluate_with(&natives, "std.native('echo')(1, second='two')"),
			json!([1, "two"])
		);
	}

	/// Arity is go-jsonnet's to check, against the parameter names given it,
	/// and it does so before Rust is called at all.
	#[test]
	fn arity_errors_are_go_jsonnets() {
		let natives = [(
			"echo",
			Native {
				parameters: ECHO.parameters,
				call: |_| panic!("called with the wrong arguments"),
			},
		)];
		for (snippet, expected) in [
			(
				"std.native('echo')(1)",
				"RUNTIME ERROR: Missing argument: second",
			),
			(
				"std.native('echo')(1, 2, 3)",
				"RUNTIME ERROR: function expected 2 positional argument(s), but got 3",
			),
			(
				"std.native('echo')(1, third=3)",
				"RUNTIME ERROR: function has no parameter third",
			),
		] {
			let error = error_with(&natives, snippet);
			assert!(error.starts_with(expected), "{snippet}: {error}");
		}
	}

	#[test]
	fn nested_values_cross_both_ways() {
		let natives = [("echo", ECHO)];
		let value = json!({
			"array": [[1, [2, []]], {}, [null]],
			"object": { "nested": { "deeper": { "list": [true, false, null] } }, "empty": {} },
		});
		assert_eq!(
			evaluate_with(&natives, &format!("std.native('echo')({value}, [{value}])")),
			json!([value, [value]])
		);

		let natives = [(
			"build",
			Native {
				parameters: &[],
				call: |_| {
					Ok(json!({
						"z": { "b": [1, { "c": null }], "a": "first" },
						"a": [[], [[]], [{}]],
					}))
				},
			},
		)];
		// Built in Rust in one order, sorted by go-jsonnet as every object is.
		let (_, value) = with_natives(&natives)
			.evaluate_snippet("std.native('build')()")
			.unwrap();
		assert_eq!(
			value.manifest().unwrap(),
			r#"{"a":[[],[[]],[{}]],"z":{"a":"first","b":[1,{"c":null}]}}"#
		);
		assert_eq!(
			evaluate_with(&natives, "std.objectFields(std.native('build')().z)"),
			json!(["a", "b"])
		);
	}

	/// Every Jsonnet number is a double. What crosses has to come back as the
	/// same double, whichever direction it went and however it is written.
	#[test]
	fn numbers_cross_both_ways_unchanged() {
		let natives = [("echo", ECHO)];
		for number in [
			"0",
			"1",
			"-1",
			"0.1",
			"0.6",
			"1e-7",
			"123456789.125",
			"9007199254740991",
			"9007199254740992",
			"9007199254740993",
			"-9007199254740992",
			"18446744073709551616",
			"1e21",
			"1e300",
			"-1e300",
			"1e-300",
			"1.7976931348623157e308",
			"5e-324",
			// Exactly representable, and still misread by serde_json's fast
			// float parser: only `float_roundtrip` reads these back exactly.
			"900719925474099.5",
			"1.5426690634407265",
			"0.09694700073489805",
		] {
			let snippet = format!(
				"local n = {number}; local echoed = std.native('echo')(n, [n])[0]; \
				 [echoed == n, std.toString(echoed), std.toString(n), echoed]"
			);
			let result = evaluate_with(&natives, &snippet);
			assert_eq!(result[0], json!(true), "{number}: {result}");
			assert_eq!(result[1], result[2], "{number}: {result}");
			// And go-jsonnet's output, read back by Rust, is the same double.
			let expected: f64 = number.parse().unwrap();
			assert_eq!(result[3].as_f64(), Some(expected), "{number}: {result}");
		}

		// Integers Rust hands back, however large, are doubles to Jsonnet.
		let natives = [(
			"integers",
			Native {
				parameters: &[],
				call: |_| Ok(json!([i64::MAX, u64::MAX, i64::MIN, 3, -3])),
			},
		)];
		assert_eq!(
			evaluate_with(
				&natives,
				"local n = std.native('integers')(); \
				 [n[0] == 9223372036854775807, n[1] == 18446744073709551615, \
				  n[2] == -9223372036854775808, std.toString(n[3]), std.toString(n[4])]"
			),
			json!([true, true, true, "3", "-3"])
		);
	}

	#[test]
	fn negative_zero_crosses_both_ways() {
		let natives = [(
			"inspect",
			Native {
				parameters: &["value"],
				call: |arguments| {
					let number = arguments[0].as_f64().expect("a number");
					Ok(json!({
						"negative": number.is_sign_negative(),
						"zero": number == 0.0,
						"back": -0.0,
					}))
				},
			},
		)];
		assert_eq!(
			evaluate_with(
				&natives,
				"local r = std.native('inspect')(-0); \
				 [r.negative, r.zero, std.toString(r.back), r.back == 0]"
			),
			json!([true, true, "-0", true])
		);
	}

	#[test]
	fn strings_cross_both_ways_unchanged() {
		let natives = [("echo", ECHO)];
		for string in [
			r#""""#,
			r#""quote \" and backslash \\""#,
			r#""<html> & 'apostrophes'""#,
			r#""control \u0001 \t \n \r \u001f \u007f""#,
			r#""embedded \u0000 NUL""#,
			r#""unicode é ß 中文 😀""#,
			r#""line separator   and  ""#,
		] {
			let snippet = format!(
				"local s = {string}; local echoed = std.native('echo')(s, {{ [s]: s }}); \
				 [echoed[0] == s, echoed[1][s] == s, std.length(echoed[0]) == std.length(s)]"
			);
			assert_eq!(
				evaluate_with(&natives, &snippet),
				json!([true, true, true]),
				"{string}"
			);
		}

		let natives = [(
			"strings",
			Native {
				parameters: &[],
				call: |_| Ok(json!({ "nul\u{0}key": "nul\u{0}value", "emoji": "\u{1f600}" })),
			},
		)];
		assert_eq!(
			evaluate_with(
				&natives,
				"local s = std.native('strings')(); \
				 [std.length(s['nul\\u0000key']), s.emoji == '\\ud83d\\ude00']"
			),
			json!([9, true])
		);
	}

	#[test]
	fn null_crosses_both_ways() {
		let natives = [("echo", ECHO)];
		assert_eq!(
			evaluate_with(&natives, "std.native('echo')(null, [null, { a: null }])"),
			json!([null, [null, { "a": null }]])
		);
		let natives = [(
			"nothing",
			Native {
				parameters: &[],
				call: |_| Ok(serde_json::Value::Null),
			},
		)];
		assert_eq!(
			evaluate_with(&natives, "std.native('nothing')() == null"),
			json!(true)
		);
	}

	/// go-jsonnet reports a native function's error as a runtime error whose
	/// message is the function's own, with the stack trace that led to it.
	#[test]
	fn a_native_functions_error_is_reported_by_go_jsonnet() {
		let natives = [(
			"fail",
			Native {
				parameters: &["why"],
				call: |arguments| Err(format!("refused: {}", arguments[0])),
			},
		)];
		let error = error_with(&natives, "{ field: std.native('fail')('because') }");
		assert!(
			error.starts_with("RUNTIME ERROR: refused: \"because\"\n"),
			"{error}"
		);
		assert!(error.contains("\tField \"field\"\t\n"), "{error}");
	}

	/// In an unwinding build, a panic in a native function is caught before
	/// it can unwind into Go. It becomes an error the evaluation reports, and
	/// the process carries on.
	///
	/// This says nothing about release builds: they are `panic = "abort"`,
	/// where the same panic ends the process, which `tests/runtime.rs` checks.
	#[cfg(panic = "unwind")]
	#[test]
	fn in_an_unwinding_build_a_native_function_that_panics_is_an_error() {
		let natives = [(
			"boom",
			Native {
				parameters: &[],
				call: |_| panic!("the native function gave up"),
			},
		)];
		let error = error_with(&natives, "std.native('boom')()");
		assert!(
			error.starts_with(
				"RUNTIME ERROR: native function boom panicked: the native function gave up\n"
			),
			"{error}"
		);
		// Still working afterwards, on this thread and the library as a whole.
		assert_eq!(
			evaluate_with(&[("echo", ECHO)], "std.native('echo')(1, 2)"),
			json!([1, 2])
		);
	}

	#[test]
	fn disabling_native_functions_leaves_none_registered() {
		let mut evaluator = with_natives(&[("echo", ECHO)]);
		let mut rc = Rc::default();
		rc.spec.disable_native_functions = true;
		evaluator.with_rc(rc).unwrap();
		assert_eq!(
			evaluator
				.evaluate_snippet("std.native('echo') == null")
				.unwrap()
				.1
				.into_json(),
			json!(true)
		);
	}

	#[test]
	fn optional_parameters_and_rtk_memoize_are_refused() {
		struct Optional;
		impl core::Function<Evaluator> for Optional {
			fn argv(&self) -> (usize, Option<usize>) {
				(2, Some(1))
			}
			fn call(&self, _: &Evaluator, _: Arguments) -> Result<Value, EvaluatorError> {
				unreachable!()
			}
		}
		let mut evaluator = evaluator();
		assert!(
			evaluator
				.with_native_function("optional", Optional)
				.is_err()
		);
		assert!(evaluator.with_rtk_memoize().is_err());
	}

	/// go-jsonnet runs on the thread that called it, and so does every native
	/// function it calls back: a Go call from C keeps its goroutine on that
	/// thread until it returns.
	#[test]
	fn native_functions_are_called_back_on_the_evaluating_thread() {
		thread_local! {
			static MARK: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
		}
		let natives = [(
			"mark",
			Native {
				parameters: &[],
				call: |_| Ok(json!(MARK.with(std::cell::Cell::get))),
			},
		)];
		// Collected so that every thread is running before any is joined.
		#[allow(clippy::needless_collect)]
		let threads: Vec<_> = (1..=8u64)
			.map(|mark| {
				std::thread::spawn(move || {
					MARK.with(|cell| cell.set(mark));
					let evaluator = with_natives(&natives);
					evaluator
						.evaluate_snippet("[std.native('mark')() for _ in std.range(1, 50)]")
						.unwrap()
						.1
						.into_json()
				})
			})
			.collect();
		for (thread, mark) in threads.into_iter().zip(1..) {
			assert_eq!(thread.join().unwrap(), json!(vec![mark; 50]));
		}
	}

	#[derive(Debug, Deserialize, Serialize, PartialEq)]
	struct Data {
		name: String,
		numbers: Vec<i32>,
	}

	#[test]
	fn serde_round_trip_and_raw_values() {
		let (context, value) = evaluator()
			.evaluate_snippet("{ name: 'world', numbers: [1, 2] }")
			.unwrap();
		let data = Data::deserialize(context.create_deserializer(value.clone())).unwrap();
		assert_eq!(
			data,
			Data {
				name: "world".into(),
				numbers: vec![1, 2]
			}
		);
		let encoded = data.serialize(context.create_serializer()).unwrap();
		assert_eq!(encoded.manifest().unwrap(), value.manifest().unwrap());
		let raw: core::RawValue<Value> =
			Deserialize::deserialize(context.create_deserializer(value.clone())).unwrap();
		let transferred = raw.serialize(context.create_serializer()).unwrap();
		assert_eq!(transferred.manifest().unwrap(), value.manifest().unwrap());
	}

	#[test]
	fn another_implementations_flags_are_not_refused() {
		let configured = |implementation: &str| -> EnvironmentSpec {
			serde_json::from_value(json!({
				"exportJsonnetImplementation": {
					"type": implementation,
					"flags": {"some-flag": "value"},
				},
			}))
			.unwrap()
		};
		let mut evaluator = evaluator();
		evaluator
			.with_environment(&configured("jrsonnet"))
			.expect("jrsonnet's flags are not go-jsonnet's to refuse");
		let error = evaluator
			.with_environment(&configured("go"))
			.expect_err("a flag addressed to go-jsonnet is refused");
		assert!(error.to_string().contains("some-flag"), "{error}");
	}

	/// One VM per evaluation, and no lock: evaluations on many threads at once
	/// neither block nor see each other's bindings.
	#[test]
	// Collected so that every thread is running before any is joined.
	#[allow(clippy::needless_collect)]
	fn evaluations_on_many_threads_are_independent() {
		let threads: Vec<_> = (0..16)
			.map(|index| {
				std::thread::spawn(move || {
					let mut evaluator = evaluator();
					evaluator
						.with_external_variable("index", &index.to_string())
						.unwrap();
					evaluator
						.evaluate_snippet(
							"std.extVar('index') + ':' + std.toString(std.length(std.range(1, 20000)))",
						)
						.unwrap()
						.1
						.into_json()
				})
			})
			.collect();
		for (index, thread) in threads.into_iter().enumerate() {
			assert_eq!(thread.join().unwrap(), json!(format!("{index}:20000")));
		}
	}
}
