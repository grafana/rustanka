use std::fmt::Write;
use std::path::Path;
use std::sync::Arc;

use rtk_jsonnet::jpath::JPath;
use rtk_spec::canonical::Environment;

#[derive(Clone, Debug)]
pub struct Engine {
	pub(crate) jsonnet: rtk_jsonnet::Engine,
	pub(crate) injected_labels: Arc<[(String, String)]>,
}

/// Exporting environments in parallel hands a clone of the engine to every
/// worker, so this must hold. Evaluators and evaluated values are `Rc`-based
/// and therefore stay on the thread that created them, but the engine itself is
/// just an `Arc` around configuration and lazily initialized implementations.
const _: () = {
	const fn assert_send_sync<T: Send + Sync>() {}
	assert_send_sync::<Engine>();
};

impl Engine {
	pub fn new(engine: rtk_jsonnet::Engine) -> Engine {
		Engine {
			jsonnet: engine,
			injected_labels: Arc::default(),
		}
	}

	/// Set labels to apply to processed manifests, with later values taking precedence.
	pub fn with_injected_labels(mut self, labels: Vec<(String, String)>) -> Self {
		self.injected_labels = labels.into();
		self
	}

	/// Evaluate `script` over the entrypoint `jpath` names, imported as `main`.
	///
	/// go-jsonnet is told the snippet is the environment's base directory, the
	/// absolute directory holding the entrypoint, because that is what Tanka
	/// tells it: `DetectLoader` builds its `JsonnetGoImplementation` with the
	/// `base` `jpath.Dirs` finds, and goimpl evaluates every snippet as
	/// `EvaluateAnonymousSnippet(vm.path, …)`. Discovery, loading and `eval` all
	/// go through `DetectLoader`, so the name is the same for each. The other
	/// implementations name the snippet as they always have.
	pub(crate) fn evaluate_entrypoint(
		&self,
		evaluator: rtk_jsonnet::Evaluator,
		jpath: &JPath,
		script: &str,
	) -> Result<rtk_jsonnet::Evaluation, crate::Error> {
		let snippet = self.entrypoint_snippet(&jpath.entrypoint, script)?;
		Ok(evaluator.evaluate_named_snippet(&jpath.base_directory, snippet)?)
	}

	/// A snippet that imports an entrypoint as `main`, for `script` to work on.
	///
	/// An entrypoint that is a function is called, whether or not any top level
	/// argument was given, and one that is not is left alone — Tanka's
	/// `evalJsonnet` asks `std.isFunction` of the import before building its
	/// wrapper, and calls a function with `()` when it has nothing to pass.
	/// Asking inside the snippet answers the same question without evaluating
	/// the entrypoint twice.
	///
	/// Top level arguments reach the entrypoint through a wrapping function for
	/// the evaluator to apply them to, and are forwarded **by name**, as
	/// `buildEvalScript` forwards them (`replicas=replicas`): passed by position,
	/// an argument for a later parameter would land in an earlier one. Every
	/// parameter is given a default because the evaluator passes only the
	/// arguments it was actually given. An entrypoint that is not a function
	/// ignores them, as Jsonnet ignores arguments to a program that takes none.
	pub(crate) fn entrypoint_snippet(
		&self,
		entrypoint: &Path,
		script: &str,
	) -> Result<String, crate::UnrepresentableEntrypoint> {
		let entrypoint = import_literal(entrypoint)?;
		let options = self.jsonnet.options();
		if !options.has_top_level_args() {
			return Ok(format!(
				"local main = (local entrypoint = import {entrypoint}; if std.isFunction(entrypoint) then entrypoint() else entrypoint); {script}"
			));
		}

		let count = options.top_level_arguments.len() + options.top_level_code.len();
		let mut arguments = String::with_capacity(count * 16);
		let mut parameters = String::with_capacity(count * 24);

		let names = options
			.top_level_arguments
			.keys()
			.chain(options.top_level_code.keys());

		for (index, name) in names.enumerate() {
			if index != 0 {
				arguments.push_str(", ");
				parameters.push_str(", ");
			}

			let _ = write!(&mut arguments, "{name}={name}");
			let _ = write!(&mut parameters, "{name} = null");
		}

		Ok(format!(
			"function({parameters}) local main = (local entrypoint = import {entrypoint}; if std.isFunction(entrypoint) then entrypoint({arguments}) else entrypoint); {script}"
		))
	}
}

/// External variable Tanka exposes an environment's own spec through.
const ENVIRONMENT_EXT_CODE: &str = "tanka.dev/environment";

/// What an inline environment gets instead of its own spec.
///
/// An inline environment is declared by the Jsonnet being evaluated, so its spec
/// is not known until after evaluation and cannot be handed to it. Tanka binds
/// the external variable to an `error` anyway (`InlineLoader.Eval`), which costs
/// nothing until something reads it and then says why it is empty rather than
/// leaving Jsonnet to report an undefined external variable.
const INLINE_ENVIRONMENT_EXT_CODE: &str = r#"error "Using tk.env and std.extVar('tanka.dev/environment') is only supported for static environments. Directly access this data using standard Jsonnet instead.""#;

/// What an environment reads about itself through `tanka.dev/environment`, and
/// through go-jsonnet's `(import 'tk').env`, which is the same variable.
///
/// Every evaluation of an environment binds it — discovery, loading and `eval`
/// alike — because tk's loaders all evaluate through their `Eval`, which binds
/// it every time. It is bound after the user's own bindings, as tk's
/// `opts.ExtCode.Set` replaces whatever the command line put there, so
/// `--ext-code tanka.dev/environment=…` cannot stand in for it.
pub(crate) enum OwnSpec<'a> {
	/// A static environment, whose `spec.json` is known before evaluating it.
	Static(&'a Environment<'static>),
	/// An inline environment, which cannot be handed what it is about to declare.
	Inline,
}

impl OwnSpec<'_> {
	/// Bind the variable. Call this after the user's bindings are applied.
	pub(crate) fn bind<E>(&self, evaluator: &mut rtk_jsonnet::Evaluator) -> Result<(), E>
	where
		E: From<serde_json::Error> + From<rtk_jsonnet::Error>,
	{
		match self {
			OwnSpec::Static(environment) => {
				let spec = serde_json::to_string(environment)?;
				evaluator.with_external_code(ENVIRONMENT_EXT_CODE, &spec)?;
			}
			OwnSpec::Inline => {
				evaluator.with_external_code(ENVIRONMENT_EXT_CODE, INLINE_ENVIRONMENT_EXT_CODE)?;
			}
		}
		Ok(())
	}
}

/// An entrypoint as a Jsonnet string literal, quotes included.
///
/// The entrypoint is imported by its absolute path, as Tanka's `evalJsonnet`
/// imports `jpath.Entrypoint`. A relative name would be resolved against the
/// importing file first, and the snippet doing the importing has no file — so
/// the process working directory decides, and a project with an entrypoint of
/// its own at the root captures every environment below it.
///
/// Separators are normalized the way Tanka's `normaliseImportPath` does, so a
/// Windows path is a valid Jsonnet string rather than a pile of escapes. The
/// literal itself is escaped, which Tanka does not bother with; a path
/// containing a quote is unusual but should not produce unparseable Jsonnet.
///
/// A path that is not valid UTF-8 is refused rather than converted lossily,
/// which would import whichever sibling is named with U+FFFD instead.
fn import_literal(entrypoint: &Path) -> Result<String, crate::UnrepresentableEntrypoint> {
	let Some(utf8) = entrypoint.to_str() else {
		return Err(crate::UnrepresentableEntrypoint {
			path: entrypoint.to_path_buf(),
		});
	};
	let entrypoint = utf8.replace('\\', "/");
	Ok(serde_json::to_string(&entrypoint).unwrap_or_else(|_| format!("\"{entrypoint}\"")))
}

#[cfg(test)]
mod tests {
	use std::path::Path;

	use super::*;

	fn engine() -> Engine {
		Engine::new(rtk_jsonnet::Engine::new(rtk_jsonnet::Options::default()))
	}

	/// The import has to name the entrypoint absolutely. A bare `main.jsonnet`
	/// is resolved against the importing file before any import path, and the
	/// snippet has no file of its own, so the process working directory decides
	/// — which means a project with an entrypoint at its root swallows every
	/// environment below it.
	#[test]
	fn imports_the_entrypoint_by_its_absolute_path() {
		let snippet = engine()
			.entrypoint_snippet(
				Path::new("/projects/demo/environments/foo/main.jsonnet"),
				"main",
			)
			.unwrap();

		assert_eq!(
			snippet,
			r#"local main = (local entrypoint = import "/projects/demo/environments/foo/main.jsonnet"; if std.isFunction(entrypoint) then entrypoint() else entrypoint); main"#
		);
	}

	#[test]
	fn normalizes_separators_and_escapes_the_literal() {
		let snippet = engine()
			.entrypoint_snippet(Path::new(r"C:\projects\demo\main.jsonnet"), "main")
			.unwrap();
		assert!(
			snippet.contains(r#"import "C:/projects/demo/main.jsonnet""#),
			"{snippet}"
		);

		let snippet = engine()
			.entrypoint_snippet(Path::new(r#"/a "quoted" dir/main.jsonnet"#), "main")
			.unwrap();
		assert!(
			snippet.contains(r#"import "/a \"quoted\" dir/main.jsonnet""#),
			"{snippet}"
		);
	}

	#[test]
	fn an_entrypoint_taking_top_level_arguments_is_called() {
		let mut options = rtk_jsonnet::Options::default();
		options
			.top_level_arguments
			.insert("name".into(), "value".into());
		let engine = Engine::new(rtk_jsonnet::Engine::new(options));

		let snippet = engine
			.entrypoint_snippet(Path::new("/demo/main.jsonnet"), "main")
			.unwrap();

		assert!(snippet.contains("function(name = null)"), "{snippet}");
		assert!(
			snippet.contains("then entrypoint(name=name) else entrypoint"),
			"{snippet}"
		);
	}
}
