use std::convert::Infallible;
use std::fmt;
use std::path::Path;
use std::path::PathBuf;
use std::rc::Rc as StdRc;
use std::sync::{Arc, RwLock, Weak};

use rtk_jsonnet_binary::Evaluator as BinaryEvaluator;
use rtk_jsonnet_core::{
	Evaluator as _, FlagsExt, Function, Hidden, Implementation, RawValue, Value as _,
};
use rtk_jsonnet_go::{
	Evaluator as GoEvaluator, Implementation as GoImplementation, Value as GoValue,
};
use rtk_jsonnet_jrsonnet::{
	Error as JrsonnetError, Evaluation as JrsonnetEvaluation, Evaluator as JrsonnetEvaluator,
	EvaluatorError as JrsonnetEvaluatorError, Flag as JrsonnetFlag,
	Implementation as JrsonnetImplementation,
};
use rtk_jsonnet_reference::{
	Evaluator as ReferenceEvaluator, Implementation as ReferenceImplementation,
	Value as ReferenceValue,
};
use rtk_spec::DeepMerge;
use rtk_spec::canonical::{
	EnvironmentSpec, JsonentImplementationOrConfig, JsonnetImplementation, Rc,
};
use rustc_hash::FxHashMap;
use serde_json::Value as Json;
use thiserror::Error;

use crate::jpath::JPath;

/// An error returned by one of the various Jsonnet implementations.
#[derive(Debug, Error)]
pub enum Error {
	/// Renders as the error underneath it: which implementation raised it is
	/// already clear from what it says, and is not the reason for it.
	#[error(transparent)]
	Jrsonnet(#[from] JrsonnetError),

	#[error(transparent)]
	Reference(#[from] rtk_jsonnet_reference::Error),

	/// Including the one a build without go-jsonnet gives when it is asked
	/// for, which says how to get it.
	#[error(transparent)]
	Go(#[from] rtk_jsonnet_go::Error),

	#[error(transparent)]
	Binary(#[from] rtk_jsonnet_binary::Error),

	#[error("native functions cannot be installed on an external Jsonnet binary")]
	NativeOnBinary,

	#[error("a jrsonnet context is unavailable for an external Jsonnet binary")]
	JrsonnetContextOnBinary,

	#[error("a jrsonnet-only native function cannot be installed on the {0} evaluator")]
	JrsonnetNativeOnEager(EagerImplementation),

	#[error("a jrsonnet context is unavailable for the {0} evaluator")]
	JrsonnetContextOnEager(EagerImplementation),

	#[error(
		"a raw value can only be attached to an evaluation by the implementation that captured it"
	)]
	ForeignRawValue,

	#[error("reading {path}: {source}")]
	Rc {
		path: String,
		#[source]
		source: rtk_spec::canonical::RcError,
	},

	#[error(
		"parsing version constraint: '{reason}'. Please check 'expectVersions.tanka' in {path}"
	)]
	UnreadableProjectTankaConstraint { path: String, reason: String },

	#[error(
		"current version '{}' does not satisfy the version required by the project: '{constraint}'. You likely need to use another version of Tanka",
		rtk_masterminds::TANKA_COMPATIBLE_VERSION
	)]
	UnsatisfiedProjectTankaVersion { constraint: String },

	#[error("could not read the installed helm version: {reason}")]
	UnreadableHelmVersion { reason: String },

	#[error(
		"helm {installed} is installed, but the project expects helm {expected}. Please check 'expectVersions.helm'"
	)]
	UnsatisfiedHelmVersion { expected: u64, installed: u64 },
}

impl From<Infallible> for Error {
	fn from(_: Infallible) -> Self {
		unreachable!()
	}
}

impl From<rtk_jsonnet_reference::EvaluatorError> for Error {
	fn from(error: rtk_jsonnet_reference::EvaluatorError) -> Self {
		rtk_jsonnet_reference::Error::from(error).into()
	}
}

impl From<rtk_jsonnet_go::EvaluatorError> for Error {
	fn from(error: rtk_jsonnet_go::EvaluatorError) -> Self {
		rtk_jsonnet_go::Error::from(error).into()
	}
}

impl From<JrsonnetEvaluatorError> for Error {
	fn from(error: JrsonnetEvaluatorError) -> Self {
		JrsonnetError::Evaluator(error).into()
	}
}

#[derive(Clone, Debug)]
pub struct Engine(Arc<EngineInternals>);

impl Engine {
	pub fn new(options: Options) -> Engine {
		let helm = if options.helm_cache {
			rtk_jsonnet_helm::Plugin::with_disk_cache(helm_cache_directory)
		} else {
			rtk_jsonnet_helm::Plugin::new()
		};
		Engine(Arc::new_cyclic(move |engine| EngineInternals {
			options,
			helm,
			implementations: RwLock::new(Implementations {
				engine: engine.clone(),
				..Default::default()
			}),
		}))
	}

	pub fn create_evaluator(&self) -> Evaluator {
		self.create_evaluator_for(None)
	}

	/// Create an evaluator for a particular environment.
	///
	/// An environment may ask to be evaluated by another Jsonnet implementation,
	/// which decides both how the result is formatted and whether Tanka's native
	/// functions exist at all — so it has to be known before the evaluator is
	/// configured, not applied to one afterwards. Taking it here is what makes
	/// that impossible to get wrong.
	pub fn create_evaluator_for(&self, environment: Option<&EnvironmentSpec>) -> Evaluator {
		Evaluator {
			engine: self.0.clone(),
			options: self.0.options.clone(),
			environment: environment.cloned(),
			evaluator: None,
		}
	}

	pub fn options(&self) -> &Options {
		&self.0.options
	}
}

#[derive(Debug)]
struct EngineInternals {
	options: Options,
	helm: rtk_jsonnet_helm::Plugin,
	implementations: RwLock<Implementations>,
}

fn helm_cache_directory(called_from: &Path) -> Option<PathBuf> {
	let root = JPath::project_root(called_from).ok()?;
	let root = root.canonicalize().unwrap_or(root);
	Some(root.join("target").join("helm"))
}

#[derive(Debug)]
pub struct Evaluator {
	engine: Arc<EngineInternals>,
	options: Options,
	environment: Option<EnvironmentSpec>,
	evaluator: Option<ImplementationEvaluator>,
}

/// A configured jrsonnet context for integrations with a custom `State`.
#[derive(Clone)]
pub struct JrsonnetContext(rtk_jsonnet_jrsonnet::Evaluator);

impl JrsonnetContext {
	pub fn context_initializer(&self) -> rtk_jsonnet_jrsonnet::ContextInitializer {
		self.0.context_initializer()
	}

	pub fn with_current<T>(&self, callback: impl FnOnce() -> T) -> T {
		self.0.with_current(callback)
	}
}

macro_rules! call_implementation_evaluator_method {
    ($self:ident, $method:ident, $($argument:expr),* $(,)?) => {
        match $self.implementation_evaluator()? {
            ImplementationEvaluator::Jrsonnet(jrsonnet) => { jrsonnet.$method($($argument),*)?; }
            ImplementationEvaluator::Reference(reference) => { reference.$method($($argument),*)?; }
            ImplementationEvaluator::Go(go) => { go.$method($($argument),*)?; }
            ImplementationEvaluator::Binary(binary) => { binary.$method($($argument),*); }
        }
    };
    (@with: $evaluator:ident, $method:ident, $($argument:expr),* $(,)?) => {
        match $evaluator {
            ImplementationEvaluator::Jrsonnet(jrsonnet) => { jrsonnet.$method($($argument),*)?; }
            ImplementationEvaluator::Reference(reference) => { reference.$method($($argument),*)?; }
            ImplementationEvaluator::Go(go) => { go.$method($($argument),*)?; }
            ImplementationEvaluator::Binary(_) => {}
        }
    };
}

impl Evaluator {
	/// Build a jrsonnet context initializer with this evaluator's native plugins.
	///
	/// This is for integrations that need a custom jrsonnet import resolver while
	/// retaining the same native functions as the main engine.
	pub fn jrsonnet_context(mut self) -> Result<JrsonnetContext, Error> {
		let options = self.options.clone();
		options.apply(&mut self)?;
		self.implementation_evaluator()?;
		match self.evaluator.expect("evaluator was populated") {
			ImplementationEvaluator::Jrsonnet(evaluator) => Ok(JrsonnetContext(evaluator)),
			ImplementationEvaluator::Binary(_) => Err(Error::JrsonnetContextOnBinary),
			eager => Err(Error::JrsonnetContextOnEager(
				eager
					.eager()
					.expect("only jrsonnet and binaries are not eager"),
			)),
		}
	}

	pub fn with_rc(&mut self, rc: Rc) -> Result<&mut Self, Error> {
		self.options.rc.spec.merge_from(rc.spec);
		let rc = self.options.rc.clone();
		let evaluator = self.populate_evaluator()?;
		call_implementation_evaluator_method!(@with: evaluator, with_rc, rc);
		Ok(self)
	}

	pub fn with_import_paths(&mut self, import_paths: Vec<PathBuf>) -> Result<&mut Self, Error> {
		call_implementation_evaluator_method!(self, with_import_paths, import_paths);
		Ok(self)
	}

	pub fn with_external_code(&mut self, key: &str, value: &str) -> Result<&mut Self, Error> {
		call_implementation_evaluator_method!(self, with_external_code, key, value);
		Ok(self)
	}

	pub fn with_native_function<F>(&mut self, key: &str, function: F) -> Result<&mut Self, Error>
	where
		F: 'static + Function<JrsonnetEvaluator>,
	{
		match self.implementation_evaluator()? {
			ImplementationEvaluator::Jrsonnet(evaluator) => {
				evaluator.with_native_function(key, function)?;
				Ok(self)
			}
			ImplementationEvaluator::Binary(_) => Err(Error::NativeOnBinary),
			eager => Err(Error::JrsonnetNativeOnEager(
				eager
					.eager()
					.expect("only jrsonnet and binaries are not eager"),
			)),
		}
	}

	pub fn with_external_variable(&mut self, key: &str, value: &str) -> Result<&mut Self, Error> {
		call_implementation_evaluator_method!(self, with_external_variable, key, value);
		Ok(self)
	}

	pub fn with_top_level_argument(&mut self, key: &str, value: &str) -> Result<&mut Self, Error> {
		call_implementation_evaluator_method!(self, with_top_level_argument, key, value);
		Ok(self)
	}

	pub fn with_top_level_code(&mut self, key: &str, value: &str) -> Result<&mut Self, Error> {
		call_implementation_evaluator_method!(self, with_top_level_code, key, value);
		Ok(self)
	}

	pub fn evaluate_file<P>(mut self, path: P) -> Result<Evaluation, Error>
	where
		P: AsRef<Path> + fmt::Debug,
	{
		self.implementation_evaluator()?;
		match self.evaluator.take().expect("evaluator was populated") {
			ImplementationEvaluator::Jrsonnet(evaluator) => evaluator
				.evaluate_file(path)
				.map(JrsonnetEvaluation::from)
				.map(Evaluation::Jrsonnet)
				.map_err(|error| JrsonnetError::Evaluator(error).into()),
			ImplementationEvaluator::Reference(evaluator) => evaluator
				.evaluate_file(path)
				.map(|(_, value)| Evaluation::Eager(EagerValue::reference(value)))
				.map_err(Error::from),
			ImplementationEvaluator::Go(evaluator) => evaluator
				.evaluate_file(path)
				.map(|(_, value)| Evaluation::Eager(EagerValue::go(value)))
				.map_err(Error::from),
			ImplementationEvaluator::Binary(evaluator) => evaluator
				.evaluate_file(path.as_ref())
				.map(|json| Evaluation::Eager(EagerValue::binary(json)))
				.map_err(Error::from),
		}
	}

	pub fn evaluate_snippet<S>(self, snippet: S) -> Result<Evaluation, Error>
	where
		S: AsRef<str> + fmt::Debug,
	{
		self.evaluate_snippet_called(None, snippet)
	}

	/// Evaluate a snippet that diagnostics should call `filename`.
	///
	/// Only go-jsonnet is handed the name, as only Tanka's goimpl names the
	/// snippets it evaluates. Every other implementation evaluates exactly as
	/// [`Evaluator::evaluate_snippet`] does, its diagnostics included.
	pub fn evaluate_named_snippet<S>(self, filename: &Path, snippet: S) -> Result<Evaluation, Error>
	where
		S: AsRef<str> + fmt::Debug,
	{
		self.evaluate_snippet_called(Some(filename), snippet)
	}

	fn evaluate_snippet_called<S>(
		mut self,
		filename: Option<&Path>,
		snippet: S,
	) -> Result<Evaluation, Error>
	where
		S: AsRef<str> + fmt::Debug,
	{
		self.implementation_evaluator()?;
		match self.evaluator.take().expect("evaluator was populated") {
			ImplementationEvaluator::Jrsonnet(evaluator) => evaluator
				.evaluate_snippet(snippet)
				.map(JrsonnetEvaluation::from)
				.map(Evaluation::Jrsonnet)
				.map_err(|error| JrsonnetError::Evaluator(error).into()),
			ImplementationEvaluator::Reference(evaluator) => evaluator
				.evaluate_snippet(snippet)
				.map(|(_, value)| Evaluation::Eager(EagerValue::reference(value)))
				.map_err(Error::from),
			ImplementationEvaluator::Go(evaluator) => match filename {
				Some(filename) => evaluator.evaluate_named_snippet(filename, snippet),
				None => evaluator.evaluate_snippet(snippet),
			}
			.map(|(_, value)| Evaluation::Eager(EagerValue::go(value)))
			.map_err(Error::from),
			ImplementationEvaluator::Binary(evaluator) => evaluator
				.evaluate_snippet(snippet.as_ref())
				.map(|json| Evaluation::Eager(EagerValue::binary(json)))
				.map_err(Error::from),
		}
	}

	/// The implementation to evaluate with, most specific request first: the
	/// command line or the project's `tkrc.yaml` (already merged into the
	/// options, the command line winning), then the environment's own
	/// `exportJsonnetImplementation`. [`None`] means jrsonnet.
	fn selected_implementation(&self) -> Option<&JsonentImplementationOrConfig> {
		if let Some(implementation) = &self.options.rc.spec.jsonnet_implementation {
			return Some(implementation);
		}
		self.environment
			.as_ref()
			.and_then(|spec| spec.export_jsonnet_implementation.as_ref())
	}

	fn implementation_evaluator(&mut self) -> Result<&mut ImplementationEvaluator, Error> {
		if let Some(ref mut evaluator) = self.evaluator {
			return Ok(evaluator);
		}
		self.populate_evaluator()
	}

	fn populate_evaluator(&mut self) -> Result<&mut ImplementationEvaluator, Error> {
		let configured = self.selected_implementation();
		let requested = configured
			.map(JsonentImplementationOrConfig::implementation)
			.cloned()
			.unwrap_or_default();
		let implementation = match requested {
			JsonnetImplementation::Binary(executable) => {
				let mut evaluator =
					BinaryEvaluator::new(executable, self.options.rc.spec.max_stack_depth);
				if let Some(JsonentImplementationOrConfig::JsonnetImplementationConfig(config)) =
					configured
				{
					for (flag, value) in &config.flags.0 {
						evaluator.with_flag(flag, value);
					}
				}
				return Ok(self
					.evaluator
					.insert(ImplementationEvaluator::Binary(evaluator)));
			}
			implementation => implementation,
		};
		// Creating an evaluator only reads the shared implementation; only the
		// first one has to initialize it. Taking the write lock unconditionally
		// would serialize every environment's evaluator construction — the whole
		// standard library included — across the pool exporting them.
		let mut created = {
			let implementations = self
				.engine
				.implementations
				.read()
				.expect("implementations should not be poisoned");
			implementations.create_evaluator(&implementation)
		};

		if created.is_none() {
			let mut implementations = self
				.engine
				.implementations
				.write()
				.expect("implementations should not be poisoned");
			implementations.maybe_init_implementation(implementation.clone())?;
			created = implementations.create_evaluator(&implementation);
		}

		let created = created.expect("implementation was initialized");
		let evaluator = self.evaluator.insert(created);

		// tk drops Tanka's native functions for an environment evaluated by a
		// jrsonnet binary, which knows nothing about them, so an environment that
		// asks for one has to lose them here as well — it may well be written to
		// notice their absence and fall back. That holds whichever embedded
		// implementation evaluates it.
		let native_functions = !self.options.rc.spec.disable_native_functions
			&& !self
				.environment
				.as_ref()
				.is_some_and(EnvironmentSpec::emulates_jrsonnet);

		if native_functions {
			// This native stores implementation values directly and has to use
			// each evaluator's own lazy callback API rather than the generic,
			// serde-based plugin interface.
			match evaluator {
				ImplementationEvaluator::Jrsonnet(jrsonnet) => {
					jrsonnet.with_rtk_memoize()?;
				}
				ImplementationEvaluator::Reference(reference) => {
					reference.with_rtk_memoize()?;
				}
				// Never under go-jsonnet: stock tk has no such function, and
				// go-jsonnet forces a native function's arguments before calling
				// it, so the value it exists to avoid computing would be computed
				// anyway.
				ImplementationEvaluator::Go(_) => {}
				ImplementationEvaluator::Binary(_) => {
					unreachable!("external binary was created above")
				}
			}
			call_implementation_evaluator_method!(@with: evaluator, with_plugin, rtk_jsonnet_native_functions::Plugin::new());
			call_implementation_evaluator_method!(@with: evaluator, with_plugin, rtk_jsonnet_regex::Plugin::new());
			call_implementation_evaluator_method!(@with: evaluator, with_plugin, self.engine.helm.clone());
			call_implementation_evaluator_method!(@with: evaluator, with_plugin, rtk_jsonnet_kustomize::Plugin::new());
		}

		// Applied on every population, not once: `with_rc` populates again, and
		// each population builds a fresh implementation evaluator that knows
		// nothing of what the last one was told.
		if let Some(environment) = &self.environment {
			call_implementation_evaluator_method!(@with: evaluator, with_environment, environment);
		}

		Ok(evaluator)
	}
}

// One per evaluator, and never moved about: boxing the large ones would only
// add an allocation to every evaluation.
#[allow(clippy::large_enum_variant)]
enum ImplementationEvaluator {
	Jrsonnet(JrsonnetEvaluator),
	Reference(ReferenceEvaluator),
	Go(GoEvaluator),
	Binary(BinaryEvaluator),
}

impl ImplementationEvaluator {
	/// Which embedded eager implementation this is, or [`None`] for jrsonnet
	/// and external binaries.
	fn eager(&self) -> Option<EagerImplementation> {
		match self {
			Self::Jrsonnet(_) | Self::Binary(_) => None,
			Self::Reference(_) => Some(EagerImplementation::Reference),
			Self::Go(_) => Some(EagerImplementation::Go),
		}
	}
}

impl fmt::Debug for ImplementationEvaluator {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Jrsonnet(value) => value.fmt(formatter),
			Self::Reference(_) => formatter.write_str("ReferenceEvaluator"),
			Self::Go(evaluator) => evaluator.fmt(formatter),
			Self::Binary(value) => value.fmt(formatter),
		}
	}
}

/// An implementation that hands back manifested JSON rather than live values.
///
/// Its values are all alike — plain JSON, every visible field forced, hidden
/// fields gone — so the engine represents them once, as an [`EagerValue`],
/// and only remembers which implementation produced one.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum EagerImplementation {
	/// The C++ interpreter, through libjsonnet.
	Reference,
	/// An external Jsonnet CLI.
	Binary,
	/// go-jsonnet, embedded through CGo and opened on first use.
	Go,
}

impl fmt::Display for EagerImplementation {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		formatter.write_str(match self {
			Self::Reference => "reference Jsonnet",
			Self::Binary => "external Jsonnet binary",
			Self::Go => "go-jsonnet",
		})
	}
}

impl EagerImplementation {
	/// An error about a value of this implementation's, as it would have
	/// raised it.
	fn error(self, message: impl fmt::Display) -> Error {
		let message = message.to_string();
		match self {
			Self::Reference => rtk_jsonnet_reference::Error::Evaluation(message).into(),
			Self::Binary => rtk_jsonnet_binary::Error::Evaluation(message).into(),
			Self::Go => rtk_jsonnet_go::Error::Evaluation(message).into(),
		}
	}
}

/// A value an eager implementation evaluated, and which one did.
#[derive(Clone, Debug)]
pub struct EagerValue {
	implementation: EagerImplementation,
	json: Json,
}

thread_local! {
	// Binary values share the reference serde adapter and its transfer slot.
	static REFERENCE_ADAPTER_SOURCE: std::cell::Cell<EagerImplementation> = const { std::cell::Cell::new(EagerImplementation::Reference) };
}

impl EagerValue {
	fn reference(value: ReferenceValue) -> Self {
		Self {
			implementation: EagerImplementation::Reference,
			json: value.into_json(),
		}
	}

	fn go(value: GoValue) -> Self {
		Self {
			implementation: EagerImplementation::Go,
			json: value.into_json(),
		}
	}

	fn binary(json: Json) -> Self {
		Self {
			implementation: EagerImplementation::Binary,
			json,
		}
	}

	pub fn into_json(self) -> Json {
		self.json
	}

	/// Another value of the same implementation.
	fn sibling(&self, json: Json) -> Self {
		Self {
			implementation: self.implementation,
			json,
		}
	}

	pub fn implementation(&self) -> EagerImplementation {
		self.implementation
	}

	pub fn json(&self) -> &Json {
		&self.json
	}

	fn manifest_into(&self, buffer: &mut String) -> Result<(), Error> {
		rtk_jsonnet_eager::manifest_into(&self.json, buffer)
			.map_err(|error| self.implementation.error(error))
	}

	/// Deserialize through the implementation's own deserializer, which is the
	/// one that can capture a [`RawValue`] and say whose it is.
	fn deserialize<'de, T>(self) -> Result<T, Error>
	where
		T: serde::Deserialize<'de>,
	{
		match self.implementation {
			implementation @ (EagerImplementation::Reference | EagerImplementation::Binary) => {
				struct Restore(EagerImplementation);
				impl Drop for Restore {
					fn drop(&mut self) {
						REFERENCE_ADAPTER_SOURCE.set(self.0);
					}
				}
				let _restore = Restore(REFERENCE_ADAPTER_SOURCE.replace(implementation));
				T::deserialize(rtk_jsonnet_reference::ValueDeserializer::from_value(
					ReferenceValue::new(self.json),
				))
				.map_err(|error| implementation.error(error))
			}
			EagerImplementation::Go => T::deserialize(
				rtk_jsonnet_go::ValueDeserializer::from_value(GoValue::new(self.json)),
			)
			.map_err(Error::from),
		}
	}
}

#[derive(Debug)]
pub enum Evaluation {
	Jrsonnet(JrsonnetEvaluation),
	Eager(EagerValue),
}

impl Evaluation {
	pub fn into_value(self) -> EvaluationValue {
		match self {
			Evaluation::Jrsonnet(evaluation) => {
				let value = evaluation.value().clone();
				EvaluationValue::Jrsonnet {
					evaluation: StdRc::new(evaluation),
					value,
				}
			}
			Evaluation::Eager(value) => EvaluationValue::Eager(value),
		}
	}
}

impl serde::Serialize for Evaluation {
	fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
	where
		S: serde::Serializer,
	{
		match self {
			Evaluation::Jrsonnet(evaluation) => evaluation.serialize(serializer),
			Evaluation::Eager(value) => value.json.serialize(serializer),
		}
	}
}

#[derive(Clone, Debug)]
pub enum EvaluationValue {
	Jrsonnet {
		// Drop the value before the evaluation: dropping the evaluation collects
		// cycles, and a live root makes it traverse the whole graph for nothing.
		value: rtk_jsonnet_jrsonnet::Value,
		evaluation: StdRc<JrsonnetEvaluation>,
	},
	Eager(EagerValue),
}

impl serde::Serialize for EvaluationValue {
	/// Serializes through the serde data model, which is lossy for numbers no
	/// data model can represent: use [`EvaluationValue::manifest_into`] for
	/// output that has to match another Jsonnet implementation exactly.
	fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
	where
		S: serde::Serializer,
	{
		match self {
			EvaluationValue::Jrsonnet { evaluation, value } => {
				evaluation.with_context(|_| value.serialize(serializer))
			}
			EvaluationValue::Eager(value) => value.json.serialize(serializer),
		}
	}
}

/// A value captured out of an evaluation without deserializing it.
///
/// Produced by deserializing anything that holds a
/// [`RawValue`](rtk_jsonnet_core::RawValue) — an [`Environment`]'s `data`, in
/// practice — and turned back into an [`EvaluationValue`] with
/// [`EvaluationValue::attach`].
///
/// [`Environment`]: rtk_spec::canonical::Environment
#[derive(Clone, Debug, Default)]
pub enum RawEvaluationValue {
	Jrsonnet(RawValue<rtk_jsonnet_jrsonnet::Value>),
	/// An eager value is plain JSON, so capturing one is simply keeping it,
	/// along with which implementation it came from.
	Eager(EagerValue),
	/// Nothing was captured, because there was nothing to capture — a field
	/// left to its default. It belongs to no implementation, so it attaches to
	/// any evaluation as that evaluation's `null`.
	#[default]
	Absent,
}

impl<'de> serde::Deserialize<'de> for RawEvaluationValue {
	fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
	where
		D: serde::Deserializer<'de>,
	{
		struct RawVisitor;

		impl<'de> serde::de::Visitor<'de> for RawVisitor {
			type Value = RawEvaluationValue;

			fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
				formatter.write_str("a value parked by a jsonnet deserializer")
			}

			fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
				if let Some(value) = rtk_jsonnet_jrsonnet::Value::take_parked() {
					return Ok(RawEvaluationValue::Jrsonnet(RawValue::new(value)));
				}
				if let Some(value) = ReferenceValue::take_parked() {
					return Ok(RawEvaluationValue::Eager(EagerValue {
						implementation: REFERENCE_ADAPTER_SOURCE.get(),
						json: value.into_json(),
					}));
				}
				if let Some(value) = GoValue::take_parked() {
					return Ok(RawEvaluationValue::Eager(EagerValue::go(value)));
				}
				Err(E::custom(
					"a raw value can only be deserialized by the jsonnet implementation that produced it",
				))
			}

			fn visit_newtype_struct<D: serde::Deserializer<'de>>(
				self,
				_: D,
			) -> Result<Self::Value, D::Error> {
				self.visit_unit()
			}
		}

		deserializer.deserialize_newtype_struct(rtk_jsonnet_core::RAW_VALUE_TOKEN, RawVisitor)
	}
}

impl serde::Serialize for RawEvaluationValue {
	fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
	where
		S: serde::Serializer,
	{
		match self {
			RawEvaluationValue::Jrsonnet(value) => value.serialize(serializer),
			RawEvaluationValue::Eager(value) => value.json.serialize(serializer),
			RawEvaluationValue::Absent => serializer.serialize_unit(),
		}
	}
}

impl DeepMerge for RawEvaluationValue {
	/// Values are opaque, so merging can only replace.
	fn merge_from(&mut self, other: Self) {
		*self = other;
	}
}

impl rtk_spec::v1alpha1::EnvironmentData<'_> for RawEvaluationValue {
	fn present() -> bool {
		true
	}
}

impl EvaluationValue {
	/// Rebuild a value captured during a deserialization that is still going on.
	///
	/// Deserializing happens inside the evaluation's context, so a value
	/// captured there can be paired with that context immediately, which is what
	/// makes captured data usable without having to hold on to the evaluation it
	/// came from. Returns [`None`] when called outside a deserialization, where
	/// there is no context to pair it with.
	///
	/// Only jrsonnet deserializes inside a live context. An eager value is
	/// plain JSON with nothing to pair it with, so it always returns [`None`];
	/// use [`EvaluationValue::attach`] for it instead.
	pub fn current(raw: RawEvaluationValue) -> Option<EvaluationValue> {
		let value = match raw {
			RawEvaluationValue::Jrsonnet(raw) => raw.into_inner(),
			RawEvaluationValue::Absent => rtk_jsonnet_jrsonnet::Value::default(),
			RawEvaluationValue::Eager(_) => return None,
		};
		let context = rtk_jsonnet_jrsonnet::Evaluator::current()?;
		Some(EvaluationValue::Jrsonnet {
			evaluation: StdRc::new(JrsonnetEvaluation::with_shared_context(
				context,
				value.clone(),
			)),
			value,
		})
	}

	/// Pair a value captured out of *this* evaluation with its context again.
	///
	/// A value captured by a different implementation cannot be attached and is
	/// refused; an [absent](RawEvaluationValue::Absent) one attaches to any
	/// evaluation as its `null`.
	pub fn attach(&self, raw: RawEvaluationValue) -> Result<EvaluationValue, Error> {
		match (self, raw) {
			(EvaluationValue::Jrsonnet { evaluation, .. }, RawEvaluationValue::Jrsonnet(raw)) => {
				Ok(EvaluationValue::Jrsonnet {
					evaluation: StdRc::clone(evaluation),
					value: raw.into_inner(),
				})
			}
			(EvaluationValue::Jrsonnet { evaluation, .. }, RawEvaluationValue::Absent) => {
				Ok(EvaluationValue::Jrsonnet {
					evaluation: StdRc::clone(evaluation),
					value: rtk_jsonnet_jrsonnet::Value::default(),
				})
			}
			(EvaluationValue::Eager(value), RawEvaluationValue::Eager(raw))
				if raw.implementation == value.implementation =>
			{
				Ok(EvaluationValue::Eager(raw))
			}
			(EvaluationValue::Eager(value), RawEvaluationValue::Absent) => {
				Ok(EvaluationValue::Eager(value.sibling(Json::Null)))
			}
			(EvaluationValue::Jrsonnet { .. } | EvaluationValue::Eager(_), _) => {
				Err(Error::ForeignRawValue)
			}
		}
	}

	/// Append this value's canonical JSON text to `buffer`.
	///
	/// This is the implementation's own manifestification rather than a serde
	/// round-trip, so output derived from it matches tk byte for byte. See
	/// [`rtk_jsonnet_core::Value::manifest_into`].
	pub fn manifest_into(&self, buffer: &mut String) -> Result<(), Error> {
		match self {
			EvaluationValue::Jrsonnet { evaluation, value } => evaluation
				.with_context(|_| value.manifest_into(buffer))
				.map_err(Error::from),
			EvaluationValue::Eager(value) => value.manifest_into(buffer),
		}
	}

	/// [`EvaluationValue::manifest_into`] into a fresh [`String`].
	pub fn manifest(&self) -> Result<String, Error> {
		let mut buffer = String::new();
		self.manifest_into(&mut buffer)?;
		Ok(buffer)
	}

	/// Like [`EvaluationValue::into_array`], but without giving up ownership.
	pub fn as_array(&self) -> Option<EvaluationArray> {
		match self {
			EvaluationValue::Jrsonnet { evaluation, value } => {
				value.as_array().map(|array| EvaluationArray::Jrsonnet {
					evaluation: StdRc::clone(evaluation),
					array,
				})
			}
			EvaluationValue::Eager(value) => {
				value.json.as_array().map(|array| EvaluationArray::Eager {
					implementation: value.implementation,
					array: array.clone(),
				})
			}
		}
	}

	/// Like [`EvaluationValue::into_object`], but without giving up ownership.
	pub fn as_object(&self) -> Option<EvaluationObject> {
		match self {
			EvaluationValue::Jrsonnet { evaluation, value } => {
				value.as_object().map(|object| EvaluationObject::Jrsonnet {
					evaluation: StdRc::clone(evaluation),
					object,
				})
			}
			EvaluationValue::Eager(value) => {
				value
					.json
					.as_object()
					.map(|object| EvaluationObject::Eager {
						implementation: value.implementation,
						object: object.clone(),
					})
			}
		}
	}

	/// This value as a string, if it is one.
	///
	/// None of the accessors need the evaluation's context: a value in hand has
	/// been evaluated already. Reach for these rather than
	/// [`EvaluationValue::deserialize`] when all that is wanted is to look at a
	/// value.
	pub fn as_str(&self) -> Option<EvaluationStr> {
		match self {
			EvaluationValue::Jrsonnet { value, .. } => value.as_str().map(EvaluationStr::Jrsonnet),
			EvaluationValue::Eager(value) => value
				.json
				.as_str()
				.map(|string| EvaluationStr::Eager(string.to_owned())),
		}
	}

	/// This value as a number, if it is one.
	pub fn as_number(&self) -> Option<f64> {
		match self {
			EvaluationValue::Jrsonnet { value, .. } => value.as_number(),
			EvaluationValue::Eager(value) => value.json.as_f64(),
		}
	}

	/// This value as a boolean, if it is one.
	pub fn as_bool(&self) -> Option<bool> {
		match self {
			EvaluationValue::Jrsonnet { value, .. } => value.as_bool(),
			EvaluationValue::Eager(value) => value.json.as_bool(),
		}
	}

	/// Whether this value is `null`.
	pub fn is_null(&self) -> bool {
		match self {
			EvaluationValue::Jrsonnet { value, .. } => value.is_null(),
			EvaluationValue::Eager(value) => value.json.is_null(),
		}
	}

	pub fn into_array(self) -> Result<EvaluationArray, Self> {
		match self {
			EvaluationValue::Jrsonnet { evaluation, value } => match value.into_array() {
				Ok(array) => Ok(EvaluationArray::Jrsonnet { evaluation, array }),
				Err(value) => Err(EvaluationValue::Jrsonnet { evaluation, value }),
			},
			EvaluationValue::Eager(EagerValue {
				implementation,
				json: Json::Array(array),
			}) => Ok(EvaluationArray::Eager {
				implementation,
				array,
			}),
			eager @ EvaluationValue::Eager(_) => Err(eager),
		}
	}

	pub fn into_object(self) -> Result<EvaluationObject, Self> {
		match self {
			EvaluationValue::Jrsonnet { evaluation, value } => match value.into_object() {
				Ok(object) => Ok(EvaluationObject::Jrsonnet { evaluation, object }),
				Err(value) => Err(EvaluationValue::Jrsonnet { evaluation, value }),
			},
			EvaluationValue::Eager(EagerValue {
				implementation,
				json: Json::Object(object),
			}) => Ok(EvaluationObject::Eager {
				implementation,
				object,
			}),
			eager @ EvaluationValue::Eager(_) => Err(eager),
		}
	}

	pub fn deserialize<'de, T>(self) -> Result<T, Error>
	where
		T: serde::Deserialize<'de>,
	{
		use rtk_jsonnet_core::Context as _;

		match self {
			EvaluationValue::Jrsonnet { evaluation, value } => evaluation
				.with_context(|context| T::deserialize(context.create_deserializer(value)))
				.map_err(Error::from),
			EvaluationValue::Eager(value) => value.deserialize(),
		}
	}
}

/// A string read out of an [`EvaluationValue`].
///
/// Derefs to [`str`], and cloning it is cheap, so it can be held on to as
/// happily as it can be compared.
#[derive(Clone, Debug)]
pub enum EvaluationStr {
	Jrsonnet(rtk_jsonnet_jrsonnet::Str),
	Eager(String),
}

impl std::ops::Deref for EvaluationStr {
	type Target = str;

	fn deref(&self) -> &str {
		match self {
			EvaluationStr::Jrsonnet(string) => string,
			EvaluationStr::Eager(string) => string,
		}
	}
}

impl fmt::Display for EvaluationStr {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		formatter.write_str(self)
	}
}

impl PartialEq<str> for EvaluationStr {
	fn eq(&self, other: &str) -> bool {
		**self == *other
	}
}

impl PartialEq<&str> for EvaluationStr {
	fn eq(&self, other: &&str) -> bool {
		**self == **other
	}
}

#[derive(Clone, Debug)]
pub enum EvaluationArray {
	Jrsonnet {
		evaluation: StdRc<JrsonnetEvaluation>,
		array: rtk_jsonnet_jrsonnet::Array,
	},
	Eager {
		implementation: EagerImplementation,
		array: Vec<Json>,
	},
}

impl EvaluationArray {
	pub fn into_values(self) -> EvaluationArrayValues {
		match self {
			EvaluationArray::Jrsonnet { evaluation, array } => EvaluationArrayValues::Jrsonnet {
				evaluation,
				values: array.into_values(),
			},
			EvaluationArray::Eager {
				implementation,
				array,
			} => EvaluationArrayValues::Eager {
				implementation,
				values: array.into_iter(),
			},
		}
	}
}

pub enum EvaluationArrayValues {
	Jrsonnet {
		evaluation: StdRc<JrsonnetEvaluation>,
		values: rtk_jsonnet_jrsonnet::ArrayValues,
	},
	Eager {
		implementation: EagerImplementation,
		values: std::vec::IntoIter<Json>,
	},
}

impl Iterator for EvaluationArrayValues {
	type Item = Result<EvaluationValue, Error>;

	fn next(&mut self) -> Option<Self::Item> {
		match self {
			EvaluationArrayValues::Jrsonnet { evaluation, values } => {
				evaluation.with_context(|_| {
					values.next().map(|value| {
						value
							.map(|value| EvaluationValue::Jrsonnet {
								evaluation: StdRc::clone(evaluation),
								value,
							})
							.map_err(Error::from)
					})
				})
			}
			EvaluationArrayValues::Eager {
				implementation,
				values,
			} => values.next().map(|json| {
				Ok(EvaluationValue::Eager(EagerValue {
					implementation: *implementation,
					json,
				}))
			}),
		}
	}
}

#[derive(Clone, Debug)]
pub enum EvaluationObject {
	Jrsonnet {
		evaluation: StdRc<JrsonnetEvaluation>,
		object: rtk_jsonnet_jrsonnet::Object,
	},
	/// Holds only what was manifested, so asking for hidden fields finds
	/// nothing more.
	Eager {
		implementation: EagerImplementation,
		object: serde_json::Map<String, Json>,
	},
}

impl EvaluationObject {
	/// This object's field names, without forcing their values.
	pub fn field_names(&self, hidden: Hidden) -> Vec<EvaluationStr> {
		match self {
			EvaluationObject::Jrsonnet { object, .. } => object
				.field_names(hidden)
				.into_iter()
				.map(EvaluationStr::Jrsonnet)
				.collect(),
			EvaluationObject::Eager { object, .. } => {
				object.keys().cloned().map(EvaluationStr::Eager).collect()
			}
		}
	}

	/// Evaluate this object's assertions without forcing its fields.
	pub fn run_assertions(&self) -> Result<(), Error> {
		match self {
			EvaluationObject::Jrsonnet { evaluation, object } => evaluation
				.with_context(|_| object.run_assertions())
				.map_err(Error::from),
			// Manifesting ran them already.
			EvaluationObject::Eager { .. } => Ok(()),
		}
	}

	/// Whether the object has a field by this name.
	///
	/// Does not force the field.
	pub fn has(&self, key: &str, hidden: Hidden) -> Result<bool, Error> {
		use rtk_jsonnet_core::Object as _;

		match self {
			EvaluationObject::Jrsonnet { evaluation, object } => evaluation
				.with_context(|_| object.has(key, hidden))
				.map_err(Error::from),
			EvaluationObject::Eager { object, .. } => Ok(object.contains_key(key)),
		}
	}

	/// The field's value, or [`None`] if the object has no such field.
	///
	/// Forces the field. Use [`EvaluationObject::has`] to ask about a field
	/// whose value is not wanted.
	pub fn get(&self, key: &str, hidden: Hidden) -> Result<Option<EvaluationValue>, Error> {
		use rtk_jsonnet_core::Object as _;

		match self {
			EvaluationObject::Jrsonnet { evaluation, object } => evaluation
				.with_context(|_| object.get(key, hidden))
				.map(|value| {
					value.map(|value| EvaluationValue::Jrsonnet {
						evaluation: StdRc::clone(evaluation),
						value,
					})
				})
				.map_err(Error::from),
			EvaluationObject::Eager {
				implementation,
				object,
			} => Ok(object.get(key).map(|json| {
				EvaluationValue::Eager(EagerValue {
					implementation: *implementation,
					json: json.clone(),
				})
			})),
		}
	}

	/// [`EvaluationObject::get`], failing when the field is absent.
	pub fn get_or_bail(&self, key: &str, hidden: Hidden) -> Result<EvaluationValue, Error> {
		use rtk_jsonnet_core::Object as _;

		match self {
			EvaluationObject::Jrsonnet { evaluation, object } => evaluation
				.with_context(|_| object.get_or_bail(key, hidden))
				.map(|value| EvaluationValue::Jrsonnet {
					evaluation: StdRc::clone(evaluation),
					value,
				})
				.map_err(Error::from),
			EvaluationObject::Eager { implementation, .. } => self
				.get(key, hidden)?
				.ok_or_else(|| implementation.error(format_args!("no such field: {key}"))),
		}
	}

	pub fn into_values(self) -> EvaluationObjectValues {
		match self {
			EvaluationObject::Jrsonnet { evaluation, object } => EvaluationObjectValues::Jrsonnet {
				evaluation,
				values: object.into_values(),
			},
			EvaluationObject::Eager {
				implementation,
				object,
			} => EvaluationObjectValues::Eager {
				implementation,
				values: object.into_values(),
			},
		}
	}

	/// Like [`EvaluationObject::into_values`], but keeping each value's field
	/// name.
	pub fn into_fields(self) -> EvaluationObjectFields {
		match self {
			EvaluationObject::Jrsonnet { evaluation, object } => EvaluationObjectFields::Jrsonnet {
				evaluation,
				fields: object.into_fields(),
			},
			EvaluationObject::Eager {
				implementation,
				object,
			} => EvaluationObjectFields::Eager {
				implementation,
				fields: object.into_iter(),
			},
		}
	}
}

pub enum EvaluationObjectFields {
	Jrsonnet {
		evaluation: StdRc<JrsonnetEvaluation>,
		fields: rtk_jsonnet_jrsonnet::ObjectFields,
	},
	Eager {
		implementation: EagerImplementation,
		fields: serde_json::map::IntoIter,
	},
}

impl Iterator for EvaluationObjectFields {
	type Item = (Box<str>, Result<EvaluationValue, Error>);

	fn next(&mut self) -> Option<Self::Item> {
		match self {
			EvaluationObjectFields::Jrsonnet { evaluation, fields } => {
				evaluation.with_context(|_| {
					let (field, value) = fields.next()?;
					let value = value
						.map(|value| EvaluationValue::Jrsonnet {
							evaluation: StdRc::clone(evaluation),
							value,
						})
						.map_err(Error::from);
					Some((field, value))
				})
			}
			EvaluationObjectFields::Eager {
				implementation,
				fields,
			} => fields.next().map(|(field, json)| {
				(
					field.into_boxed_str(),
					Ok(EvaluationValue::Eager(EagerValue {
						implementation: *implementation,
						json,
					})),
				)
			}),
		}
	}
}

pub enum EvaluationObjectValues {
	Jrsonnet {
		evaluation: StdRc<JrsonnetEvaluation>,
		values: rtk_jsonnet_jrsonnet::ObjectValues,
	},
	Eager {
		implementation: EagerImplementation,
		values: serde_json::map::IntoValues,
	},
}

impl Iterator for EvaluationObjectValues {
	type Item = Result<EvaluationValue, Error>;

	fn next(&mut self) -> Option<Self::Item> {
		match self {
			EvaluationObjectValues::Jrsonnet { evaluation, values } => {
				evaluation.with_context(|_| {
					values.next().map(|value| {
						value
							.map(|value| EvaluationValue::Jrsonnet {
								evaluation: StdRc::clone(evaluation),
								value,
							})
							.map_err(Error::from)
					})
				})
			}
			EvaluationObjectValues::Eager {
				implementation,
				values,
			} => values.next().map(|json| {
				Ok(EvaluationValue::Eager(EagerValue {
					implementation: *implementation,
					json,
				}))
			}),
		}
	}
}

#[derive(Debug, Default)]
struct Implementations {
	engine: Weak<EngineInternals>,
	jrsonnet: Option<JrsonnetImplementation>,
	reference: Option<ReferenceImplementation>,
	go: Option<GoImplementation>,
}

impl Implementations {
	/// Create an evaluator for `implementation`, if that is one rtk implements
	/// and has already initialized.
	fn create_evaluator(
		&self,
		implementation: &JsonnetImplementation,
	) -> Option<ImplementationEvaluator> {
		match implementation {
			JsonnetImplementation::Jrsonnet => self
				.jrsonnet
				.as_ref()
				.map(|jrsonnet| ImplementationEvaluator::Jrsonnet(jrsonnet.create_evaluator())),
			JsonnetImplementation::Reference => self.reference.as_ref().map(|reference| {
				ImplementationEvaluator::Reference(Implementation::create_evaluator(reference))
			}),
			JsonnetImplementation::GoJsonnet => self
				.go
				.as_ref()
				.map(|go| ImplementationEvaluator::Go(Implementation::create_evaluator(go))),
			// Run as a subprocess, with no shared implementation to create from.
			JsonnetImplementation::Binary(_) => None,
		}
	}

	pub fn maybe_init_implementation(
		&mut self,
		implementation: JsonnetImplementation,
	) -> Result<(), Error> {
		let Some(engine) = Weak::upgrade(&self.engine) else {
			panic!("attempt to use implementations after engine is dropped");
		};

		let ready = match &implementation {
			JsonnetImplementation::Reference => self.reference.is_some(),
			JsonnetImplementation::Jrsonnet => self.jrsonnet.is_some(),
			JsonnetImplementation::GoJsonnet => self.go.is_some(),
			JsonnetImplementation::Binary(_) => {
				unreachable!("external binaries need no shared implementation")
			}
		};
		if ready {
			return Ok(());
		}

		match implementation {
			JsonnetImplementation::Reference => {
				self.reference = Some(ReferenceImplementation::new()?);
				Ok(())
			}
			JsonnetImplementation::Jrsonnet => {
				let flags = engine
					.options
					.rc
					.flags::<JrsonnetFlag>()
					.map_err(JrsonnetError::Flag)?;
				self.jrsonnet = Some(JrsonnetImplementation::new(flags)?);
				Ok(())
			}
			// Never falls back: a build without go-jsonnet says so, and how to
			// get it, rather than evaluate with something else.
			JsonnetImplementation::GoJsonnet => {
				self.go = Some(GoImplementation::new()?);
				Ok(())
			}
			JsonnetImplementation::Binary(_) => {
				unreachable!("external binaries need no shared implementation")
			}
		}
	}
}

#[derive(Clone, Debug, Default)]
pub struct Options {
	pub rc: Rc,
	pub helm_cache: bool,

	pub ext_code: FxHashMap<Box<str>, Box<str>>,
	pub ext_variables: FxHashMap<Box<str>, Box<str>>,
	pub top_level_arguments: FxHashMap<Box<str>, Box<str>>,
	pub top_level_code: FxHashMap<Box<str>, Box<str>>,

	/// How deep evaluation may recurse before it is called a runaway.
	///
	/// Overrides whatever the project's configuration asks for, being the more
	/// direct request of the two. Without either setting, the selected backend
	/// uses its own default.
	pub max_stack: Option<usize>,
}

impl Options {
	/// These options with the project's own `tkrc.yaml` merged in.
	///
	/// tk uses `tkrc.yaml` only to mark where a project starts and never reads
	/// what is in it. rtk reads it, so a project can name the Jsonnet
	/// implementation to use, how deep evaluation may recurse, whether Tanka's
	/// native functions exist, and the versions it expects of its tools. A
	/// project without one is configured exactly as before.
	///
	/// The more direct request still wins: [`Options::apply`] overrides the
	/// configured stack depth with `--max-stack` when that was given.
	pub fn for_project(&self, jpath: &JPath) -> Result<Options, Error> {
		let Some(path) = jpath.rc.as_deref() else {
			return Ok(self.clone());
		};

		let rc = rtk_spec::canonical::Rc::load(path).map_err(|source| Error::Rc {
			path: path.display().to_string(),
			source,
		})?;

		let mut options = self.clone();
		let requested_implementation = options.rc.spec.jsonnet_implementation.clone();
		options.rc.spec.merge_from(rc.spec);
		// A command-line choice already in options is more specific than a
		// project's default. Keep the project's other settings.
		if let Some(requested_implementation) = requested_implementation {
			options.rc.spec.jsonnet_implementation = Some(requested_implementation);
		}
		options.check_expected_tanka_version(path)?;
		options.check_expected_helm_version()?;
		Ok(options)
	}

	/// Refuse to work with a helm the project did not ask for.
	///
	/// Only a project that named one pays for this: helm has to be run to be
	/// asked its version, so a project that said nothing is never made to wait
	/// for it. Checked here rather than when a chart is first rendered because
	/// the helm plugin is shared by every project an export touches, while this
	/// expectation belongs to one of them.
	///
	/// `expectVersions.helm` names a major version, so that is all that is
	/// compared. rtk has no tk behaviour to match: tk never reads this file.
	fn check_expected_helm_version(&self) -> Result<(), Error> {
		let Some(expected) = self
			.rc
			.spec
			.expect_versions
			.as_ref()
			.and_then(|versions| versions.helm)
		else {
			return Ok(());
		};

		let expected_major = match expected {
			rtk_spec::canonical::HelmVersion::V3 => 3,
			rtk_spec::canonical::HelmVersion::V4 => 4,
		};

		let installed = rtk_jsonnet_helm::installed_helm_major_version().map_err(|reason| {
			Error::UnreadableHelmVersion {
				reason: reason.into_string(),
			}
		})?;

		if installed == expected_major {
			return Ok(());
		}

		Err(Error::UnsatisfiedHelmVersion {
			expected: expected_major,
			installed,
		})
	}

	/// Refuse to work in a project that asked for a different Tanka.
	///
	/// The environment-level `spec.expectVersions.tanka` is checked where tk
	/// checks it, which leaves `eval` and `env list` out. This one is a
	/// statement about the whole project rather than about one environment, and
	/// is checked as soon as the project's configuration is read — so every
	/// command that evaluates anything honours it. There is no tk behaviour to
	/// match: tk never reads this file.
	fn check_expected_tanka_version(&self, path: &Path) -> Result<(), Error> {
		let Some(constraint) = self
			.rc
			.spec
			.expect_versions
			.as_ref()
			.and_then(|versions| versions.tanka.as_deref())
			.filter(|constraint| !constraint.is_empty())
		else {
			return Ok(());
		};

		let constraints = rtk_masterminds::Constraints::parse(constraint).map_err(|source| {
			Error::UnreadableProjectTankaConstraint {
				path: path.display().to_string(),
				reason: source.to_string(),
			}
		})?;

		if constraints.matches(&rtk_masterminds::tanka_version()) {
			return Ok(());
		}

		Err(Error::UnsatisfiedProjectTankaVersion {
			constraint: constraint.to_owned(),
		})
	}

	pub fn apply(&self, evaluator: &mut Evaluator) -> Result<(), Error> {
		let rc = match self.max_stack {
			Some(max_stack) => {
				let mut rc = self.rc.clone();
				rc.spec.max_stack_depth = Some(max_stack);
				rc
			}
			None => self.rc.clone(),
		};

		evaluator.with_rc(rc)?;

		for (top_level_code, value) in &self.ext_code {
			evaluator.with_external_code(top_level_code, value)?;
		}
		for (top_level_args, value) in &self.ext_variables {
			evaluator.with_external_variable(top_level_args, value)?;
		}

		for (top_level_args, value) in &self.top_level_arguments {
			evaluator.with_top_level_argument(top_level_args, value)?;
		}
		for (top_level_code, value) in &self.top_level_code {
			evaluator.with_top_level_code(top_level_code, value)?;
		}

		Ok(())
	}

	pub fn has_top_level_args(&self) -> bool {
		!self.top_level_arguments.is_empty() || !self.top_level_code.is_empty()
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::fs;

	#[cfg(unix)]
	#[test]
	fn binary_values_keep_their_provenance() {
		let file = tempfile::NamedTempFile::new().unwrap();
		fs::write(file.path(), "42").unwrap();
		let engine = Engine::new(Options::default());
		let value = engine
			.create_evaluator_for(Some(&environment_spec(Some("binary:/bin/cat"))))
			.evaluate_file(file.path())
			.unwrap()
			.into_value();
		let EvaluationValue::Eager(eager) = &value else {
			panic!("expected eager JSON")
		};
		assert_eq!(eager.implementation(), EagerImplementation::Binary);
		let raw = value.clone().deserialize::<RawEvaluationValue>().unwrap();
		assert!(
			EvaluationValue::Eager(EagerValue::reference(ReferenceValue::new(Json::Null)))
				.attach(raw.clone())
				.is_err()
		);
		assert_eq!(value.attach(raw).unwrap().as_number(), Some(42.0));
	}

	#[test]
	fn evaluates_composed_native_plugins() {
		let evaluation = Engine::new(Options::default())
			.create_evaluator()
			.evaluate_snippet(
				r#"{
					escaped: std.native("escapeStringRegex")("a.b"),
					json: std.native("manifestJsonFromJson")('{"a":1}', 2),
					matched: std.native("regexMatch")("^a", "abc"),
					parsedJson: std.native("parseJson")('{"a":1}'),
					parsedYaml: std.native("parseYaml")("mode: 0755"),
					sha256: std.native("sha256")("foo"),
					substituted: std.native("regexSubst")("a", "banana", "o"),
					yaml: std.native("manifestYamlFromJson")('{"a":1}'),
				}"#,
			)
			.unwrap();
		assert_eq!(
			serde_json::to_value(evaluation).unwrap(),
			serde_json::json!({
				"escaped": "a\\.b",
				"json": "{\n  \"a\": 1\n}\n",
				"matched": true,
				"parsedJson": {"a": 1},
				"parsedYaml": [{"mode": 493}],
				"sha256": "2c26b46b68ffc68ff99b453c1d30413413422d706483bfa0f98a5e886266e7ae",
				"substituted": "bonono",
				"yaml": "a: 1\n",
			})
		);
	}

	#[test]
	fn helm_template_validates_release_name_before_loading_chart() {
		let temp = tempfile::tempdir().unwrap();
		let called_from = serde_json::to_string(&temp.path().join("main.jsonnet")).unwrap();
		let invalid = "first argument 'name' is invalid: a lowercase RFC 1123 subdomain";
		let too_long = "first argument 'name' is too long (max: 53 characters)";
		for (name, expected) in [
			("test", "chart path does not exist"),
			("./hello-somewhere", invalid),
			("--hello-somewhere", invalid),
			("this.shouldwork", "chart path does not exist"),
			(&"a".repeat(54), too_long),
			("", invalid),
		] {
			let snippet = format!(
				r#"std.native("helmTemplate")({}, "missing-chart", {{ calledFrom: {called_from} }})"#,
				serde_json::to_string(name).unwrap()
			);
			let error = Engine::new(Options::default())
				.create_evaluator()
				.evaluate_snippet(snippet)
				.unwrap_err();
			assert!(error.to_string().contains(expected), "{name}: {error}");
		}
	}

	#[test]
	fn helm_cache_directory_follows_each_tanka_project_root() {
		let temp = tempfile::tempdir().unwrap();
		let first = temp.path().join("first");
		let second = temp.path().join("second");
		for root in [&first, &second] {
			fs::create_dir_all(root.join("environments/demo")).unwrap();
			fs::write(root.join("tkrc.yaml"), "{}\n").unwrap();
		}

		let first_cache =
			helm_cache_directory(&first.join("environments/demo/main.jsonnet")).unwrap();
		let second_cache =
			helm_cache_directory(&second.join("environments/demo/main.jsonnet")).unwrap();

		assert_eq!(
			first_cache,
			first.canonicalize().unwrap().join("target/helm")
		);
		assert_eq!(
			second_cache,
			second.canonicalize().unwrap().join("target/helm")
		);
		assert_ne!(first_cache, second_cache);
	}

	#[test]
	fn evaluates_rtk_memoize_without_forcing_a_hit() {
		let evaluation = Engine::new(Options::default())
			.create_evaluator()
			.evaluate_snippet(
				r#"{
					first: std.native("rtkMemoize")("engine-test", "first"),
					second: std.native("rtkMemoize")(
						value=error "must not evaluate",
						key="engine-test",
					),
				}"#,
			)
			.unwrap();

		assert_eq!(
			serde_json::to_value(evaluation).unwrap(),
			serde_json::json!({ "first": "first", "second": "first" })
		);
	}

	/// Memoizing is for carrying a value from one environment to the next.
	///
	/// Jsonnet already memoizes within a single evaluation, so a cache that did
	/// not outlive one would do nothing at all. A worker exports environments
	/// one after another, and this is the work that saves them.
	#[test]
	fn environments_on_one_thread_share_memoized_values() {
		let engine = Engine::new(Options::default());
		let first = environment_in("first");
		let second = environment_in("second");

		assert_eq!(
			evaluate_as(
				&engine,
				Some(&first),
				r#"std.native("rtkMemoize")("shared-between-environments", "computed once")"#
			),
			serde_json::json!("computed once")
		);

		// The candidate would fail if this environment computed it again.
		assert_eq!(
			evaluate_as(
				&engine,
				Some(&second),
				r#"std.native("rtkMemoize")(
					"shared-between-environments",
					error "must not evaluate",
				)"#
			),
			serde_json::json!("computed once"),
			"the second environment did not reuse what the first had memoized"
		);
	}

	/// Which is why a memoized value must not depend on its environment.
	///
	/// It keeps the external variables of whichever environment computed it, so
	/// one that reads them reports that environment's answer forever after.
	/// Anything that varies per environment belongs in the key instead.
	#[test]
	fn a_memoized_value_keeps_the_environment_that_computed_it() {
		let engine_reading = |answer: &str| {
			let mut options = Options::default();
			options.ext_variables.insert("where".into(), answer.into());
			Engine::new(options)
		};
		let snippet = r#"std.native("rtkMemoize")(
			"environment-dependent",
			{ where: std.extVar("where") },
		)"#;

		assert_eq!(
			evaluate_as(&engine_reading("first"), None, snippet)["where"],
			serde_json::json!("first")
		);
		assert_eq!(
			evaluate_as(&engine_reading("second"), None, snippet)["where"],
			serde_json::json!("first"),
			"a memoized value should carry the environment that computed it"
		);
	}

	/// A cache miss manifests the value before sharing it with other workers, so
	/// imports are resolved by the evaluation that computes the value.
	#[test]
	fn imports_resolve_against_the_evaluation_that_computes_them() {
		let first = tempfile::tempdir().unwrap();
		let second = tempfile::tempdir().unwrap();
		fs::write(first.path().join("shared.libsonnet"), r#""from the first""#).unwrap();
		fs::write(
			second.path().join("shared.libsonnet"),
			r#""from the second""#,
		)
		.unwrap();

		let engine = Engine::new(Options::default());
		let evaluate_from = |directory: &Path, snippet: &str| {
			let mut evaluator = engine.create_evaluator();
			engine.options().apply(&mut evaluator).unwrap();
			evaluator
				.with_import_paths(vec![directory.to_path_buf()])
				.unwrap();
			serde_json::to_value(evaluator.evaluate_snippet(snippet).unwrap()).unwrap()
		};

		assert_eq!(
			evaluate_from(
				first.path(),
				r#"std.native("rtkMemoize")(
					"lazy-import",
					{ imported: import "shared.libsonnet" },
				).imported"#
			),
			serde_json::json!("from the first")
		);

		assert_eq!(
			evaluate_from(
				second.path(),
				r#"std.native("rtkMemoize")(
					"lazy-import",
					error "must not evaluate",
				).imported"#
			),
			serde_json::json!("from the first")
		);
	}

	/// An environment spec that differs from another only in where it deploys.
	fn environment_in(namespace: &str) -> EnvironmentSpec {
		serde_json::from_str(&format!(r#"{{ "namespace": "{namespace}" }}"#))
			.expect("a valid environment spec")
	}

	/// Evaluate `snippet` the way `environment` would be evaluated.
	fn evaluate_as(
		engine: &Engine,
		environment: Option<&EnvironmentSpec>,
		snippet: &str,
	) -> serde_json::Value {
		let mut evaluator = engine.create_evaluator_for(environment);
		engine.options().apply(&mut evaluator).unwrap();
		serde_json::to_value(evaluator.evaluate_snippet(snippet).unwrap()).unwrap()
	}

	/// An environment spec, built the way one is really read.
	fn environment_spec(implementation: Option<&str>) -> EnvironmentSpec {
		let spec = match implementation {
			Some(implementation) => {
				format!(r#"{{ "exportJsonnetImplementation": "{implementation}" }}"#)
			}
			None => "{}".to_owned(),
		};

		serde_json::from_str(&spec).expect("a valid environment spec")
	}

	/// Everything about an evaluation that the requested implementation decides.
	const FORMATTING: &str = r#"{
		floats: std.toString(0.6),
		memoizeMissing: std.native("rtkMemoize") == null,
		nativeFunctionsMissing: std.native("sha256") == null,
		yamlDoc: std.manifestYamlDoc({ a: "b" }, false, false),
		yamlStream: std.manifestYamlStream([]),
	}"#;

	fn formatting_of(engine: &Engine, environment: Option<&EnvironmentSpec>) -> serde_json::Value {
		let mut evaluator = engine.create_evaluator_for(environment);
		engine.options().apply(&mut evaluator).unwrap();
		serde_json::to_value(evaluator.evaluate_snippet(FORMATTING).unwrap()).unwrap()
	}

	#[test]
	fn an_environment_can_ask_to_be_formatted_like_the_jrsonnet_binary() {
		let engine = Engine::new(Options::default());

		// The embedded evaluator imitates the jrsonnet binary, including the
		// absence of Tanka's native functions.
		assert_eq!(
			formatting_of(&engine, Some(&environment_spec(Some("jrsonnet")))),
			serde_json::json!({
				"floats": "0.6",
				"memoizeMissing": true,
				"nativeFunctionsMissing": true,
				"yamlDoc": "a: b",
				"yamlStream": "...\n",
			})
		);

		// An environment that asks for nothing is formatted the way tk formats it,
		// which is go-jsonnet's way.
		assert_eq!(
			formatting_of(&engine, Some(&environment_spec(None))),
			serde_json::json!({
				"floats": "0.59999999999999998",
				"memoizeMissing": false,
				"nativeFunctionsMissing": false,
				"yamlDoc": "a: \"b\"",
				"yamlStream": "---\n\n...\n",
			})
		);
	}

	#[test]
	fn formatting_does_not_outlast_the_environment_that_asked_for_it() {
		let engine = Engine::new(Options::default());

		// Some of how a value is formatted belongs to the thread doing the
		// formatting, and a thread exporting several environments does them one
		// after another. What one environment asked for must not decide how the
		// next one is written out.
		let jrsonnet = environment_spec(Some("jrsonnet"));
		assert_eq!(formatting_of(&engine, Some(&jrsonnet))["floats"], "0.6");

		let plain = environment_spec(None);
		assert_eq!(
			formatting_of(&engine, Some(&plain))["floats"],
			"0.59999999999999998",
			"the previous environment's formatting leaked into this one"
		);
	}

	/// A project with a `tkrc.yaml`, and a jpath pointing at it.
	fn project(tkrc: Option<&str>) -> (tempfile::TempDir, JPath) {
		let directory = tempfile::tempdir().expect("a temporary directory");
		std::fs::write(directory.path().join("jsonnetfile.json"), "{}").expect("the marker");
		if let Some(contents) = tkrc {
			std::fs::write(directory.path().join("tkrc.yaml"), contents).expect("the tkrc");
		}
		std::fs::write(directory.path().join("main.jsonnet"), "{}").expect("the entrypoint");
		let jpath = JPath::resolve(&directory.path().join("main.jsonnet")).expect("it resolves");
		(directory, jpath)
	}

	/// tk uses `tkrc.yaml` only to mark where a project starts. rtk reads it, so
	/// its settings finally reach evaluation — nothing loaded the file before.
	#[test]
	fn a_projects_configuration_is_read_from_its_tkrc() {
		let (_directory, jpath) = project(Some("spec:\n  maxStackDepth: 42\n"));
		let options = Options::default()
			.for_project(&jpath)
			.expect("the tkrc reads");
		assert_eq!(options.rc.spec.max_stack_depth, Some(42));
	}

	#[test]
	fn a_reference_request_does_not_evaluate_with_jrsonnet() {
		let mut options = Options::default();
		options.rc.spec.jsonnet_implementation = Some(
			rtk_spec::canonical::JsonentImplementationOrConfig::JsonnetImplementation(
				JsonnetImplementation::Reference,
			),
		);
		let result = Engine::new(options)
			.create_evaluator()
			.evaluate_snippet("1");
		match result {
			Ok(evaluation) => assert!(matches!(
				evaluation,
				Evaluation::Eager(EagerValue {
					implementation: EagerImplementation::Reference,
					..
				})
			)),
			Err(Error::Reference(
				rtk_jsonnet_reference::Error::Load { .. }
				| rtk_jsonnet_reference::Error::Version { .. },
			)) => (),
			Err(error) => panic!("reference selection failed: {error}"),
		}
	}

	fn reference_engine() -> Option<Engine> {
		ReferenceImplementation::installed_for_tests()?;
		let mut options = Options::default();
		options.rc.spec.jsonnet_implementation = Some(
			rtk_spec::canonical::JsonentImplementationOrConfig::JsonnetImplementation(
				JsonnetImplementation::Reference,
			),
		);
		Some(Engine::new(options))
	}

	#[test]
	fn environment_can_select_reference_without_a_project_choice() {
		if ReferenceImplementation::installed_for_tests().is_none() {
			return;
		}
		let engine = Engine::new(Options::default());
		let environment = environment_spec(Some("c++"));
		let mut evaluator = engine.create_evaluator_for(Some(&environment));
		engine.options().apply(&mut evaluator).unwrap();
		assert!(matches!(
			evaluator.evaluate_snippet("1").unwrap(),
			Evaluation::Eager(EagerValue {
				implementation: EagerImplementation::Reference,
				..
			})
		));
	}

	#[test]
	fn reference_evaluates_values_and_fails_eagerly() {
		let Some(engine) = reference_engine() else {
			return;
		};
		let value = engine
			.create_evaluator()
			.evaluate_snippet(r#"{ label: "hello", items: [false, 2], hidden:: error "hidden" }"#)
			.unwrap()
			.into_value();
		let object = value.as_object().unwrap();
		assert_eq!(object.field_names(Hidden::Skip).len(), 2);
		assert!(object.get("hidden", Hidden::Include).unwrap().is_none());
		assert_eq!(
			object
				.get_or_bail("label", Hidden::Skip)
				.unwrap()
				.as_str()
				.as_deref(),
			Some("hello")
		);
		let items = object
			.get_or_bail("items", Hidden::Skip)
			.unwrap()
			.into_array()
			.unwrap();
		let items: Vec<_> = items
			.into_values()
			.map(|v| v.unwrap().manifest().unwrap())
			.collect();
		assert_eq!(items, ["false", "2"]);
		assert!(
			engine
				.create_evaluator()
				.evaluate_snippet(r#"{ ok: 1, bad: error "eager" }"#)
				.is_err()
		);
		assert_eq!(
			engine
				.create_evaluator()
				.evaluate_snippet(r#"std.native("regexMatch")("^a", "abc")"#)
				.unwrap()
				.into_value()
				.as_bool(),
			Some(true)
		);
	}

	#[test]
	fn reference_transfers_raw_environment_data() {
		use rtk_spec::canonical::Environment;
		let Some(engine) = reference_engine() else {
			return;
		};
		let value = engine
			.create_evaluator()
			.evaluate_snippet(
				r#"{
			apiVersion: "tanka.dev/v1alpha1", kind: "Environment",
			metadata: { name: "demo" }, spec: { namespace: "demo" },
			data: { resources: [{ kind: "ConfigMap", apiVersion: "v1" }] },
		}"#,
			)
			.unwrap()
			.into_value();
		let environment: Environment<'_, RawEvaluationValue> = value.clone().deserialize().unwrap();
		let data = value.attach(environment.data).unwrap();
		assert_eq!(
			data.as_object()
				.unwrap()
				.get_or_bail("resources", Hidden::Skip)
				.unwrap()
				.as_array()
				.unwrap()
				.into_values()
				.count(),
			1
		);
	}

	#[test]
	fn absent_raw_values_attach_to_either_implementation() {
		let jrsonnet = Engine::new(Options::default())
			.create_evaluator()
			.evaluate_snippet("{}")
			.unwrap()
			.into_value();
		assert!(
			jrsonnet
				.attach(RawEvaluationValue::default())
				.unwrap()
				.is_null()
		);

		let Some(engine) = reference_engine() else {
			return;
		};
		let reference = engine
			.create_evaluator()
			.evaluate_snippet("{}")
			.unwrap()
			.into_value();
		assert!(
			reference
				.attach(RawEvaluationValue::default())
				.unwrap()
				.is_null()
		);
	}

	#[test]
	fn a_raw_value_from_another_implementation_is_refused() {
		use rtk_spec::canonical::Environment;
		let Some(engine) = reference_engine() else {
			return;
		};
		let snippet = r#"{
			apiVersion: "tanka.dev/v1alpha1", kind: "Environment",
			metadata: { name: "demo" }, spec: {}, data: { answer: 42 },
		}"#;
		let jrsonnet = Engine::new(Options::default())
			.create_evaluator()
			.evaluate_snippet(snippet)
			.unwrap()
			.into_value();
		let reference = engine
			.create_evaluator()
			.evaluate_snippet(snippet)
			.unwrap()
			.into_value();
		let from_jrsonnet: Environment<'_, RawEvaluationValue> =
			jrsonnet.clone().deserialize().unwrap();
		let from_reference: Environment<'_, RawEvaluationValue> =
			reference.clone().deserialize().unwrap();
		assert!(matches!(
			reference.attach(from_jrsonnet.data),
			Err(Error::ForeignRawValue)
		));
		assert!(matches!(
			jrsonnet.attach(from_reference.data),
			Err(Error::ForeignRawValue)
		));
	}

	#[test]
	fn reference_errors_are_reported_once() {
		let Some(engine) = reference_engine() else {
			return;
		};
		let error = engine
			.create_evaluator()
			.evaluate_snippet("error 'boom'")
			.expect_err("an error")
			.to_string();
		assert!(error.starts_with("RUNTIME ERROR: boom"), "{error}");
	}

	#[test]
	fn reference_evaluates_files_and_inline_environments() {
		let Some(engine) = reference_engine() else {
			return;
		};
		let directory = tempfile::tempdir().unwrap();
		let file = directory.path().join("main.jsonnet");
		fs::write(&file, r"{ answer: 42 }").unwrap();
		let result = engine.create_evaluator().evaluate_file(&file).unwrap();
		assert!(matches!(
			result,
			Evaluation::Eager(EagerValue {
				implementation: EagerImplementation::Reference,
				..
			})
		));
		assert_eq!(
			result
				.into_value()
				.as_object()
				.unwrap()
				.get_or_bail("answer", Hidden::Skip)
				.unwrap()
				.as_number(),
			Some(42.0)
		);

		let environment = environment_in("inline");
		assert_eq!(
			evaluate_as(&engine, Some(&environment), r#"{ namespace: "inline" }"#),
			serde_json::json!({"namespace": "inline"})
		);
	}

	#[test]
	fn jrsonnet_only_native_rejects_reference() {
		let Some(engine) = reference_engine() else {
			return;
		};
		let mut evaluator = engine.create_evaluator();
		struct JrsonnetOnly;
		impl Function<JrsonnetEvaluator> for JrsonnetOnly {
			fn argv(&self) -> (usize, Option<usize>) {
				(0, None)
			}
			fn call(
				&self,
				_: &JrsonnetEvaluator,
				_: <JrsonnetEvaluator as rtk_jsonnet_core::Evaluator>::Arguments,
			) -> Result<rtk_jsonnet_jrsonnet::Value, JrsonnetEvaluatorError> {
				unreachable!()
			}
		}
		let error = evaluator.with_native_function("custom", JrsonnetOnly);
		assert!(matches!(
			error,
			Err(Error::JrsonnetNativeOnEager(EagerImplementation::Reference))
		));
	}

	#[test]
	fn an_explicit_implementation_beats_the_projects_default() {
		let (_directory, jpath) = project(Some("spec:\n  jsonnetImplementation: jrsonnet\n"));
		let mut options = Options::default();
		options.rc.spec.jsonnet_implementation = Some(
			rtk_spec::canonical::JsonentImplementationOrConfig::JsonnetImplementation(
				JsonnetImplementation::Reference,
			),
		);
		let options = options.for_project(&jpath).expect("project configuration");
		assert!(matches!(
			options
				.rc
				.spec
				.jsonnet_implementation
				.as_ref()
				.map(rtk_spec::canonical::JsonentImplementationOrConfig::implementation),
			Some(JsonnetImplementation::Reference)
		));
	}

	#[test]
	fn a_project_without_a_tkrc_is_configured_as_before() {
		let (_directory, jpath) = project(None);
		assert!(jpath.rc.is_none(), "there is no tkrc to find");
		let options = Options::default()
			.for_project(&jpath)
			.expect("nothing to read");
		assert_eq!(options.rc.spec.max_stack_depth, None);
	}

	/// The flag is the more direct request, so it wins — but only when it was
	/// actually given. It used to carry a default of 500, which was passed on
	/// every run and so beat the project's depth every time, which is why
	/// `maxStackDepth` could never take effect.
	#[test]
	fn a_given_max_stack_beats_the_projects_depth() {
		let (_directory, jpath) = project(Some("spec:\n  maxStackDepth: 42\n"));

		let configured = Options::default()
			.for_project(&jpath)
			.expect("the tkrc reads");
		assert_eq!(configured.rc.spec.max_stack_depth, Some(42));

		let overridden = Options {
			max_stack: Some(900),
			..Options::default()
		}
		.for_project(&jpath)
		.expect("the tkrc reads");
		// `apply` is what resolves the two, and prefers the flag.
		assert_eq!(overridden.max_stack, Some(900));
		assert_eq!(overridden.rc.spec.max_stack_depth, Some(42));
	}

	#[test]
	fn a_project_demanding_another_tanka_is_refused() {
		let (_directory, jpath) =
			project(Some("spec:\n  expectVersions:\n    tanka: \">=0.99.0\"\n"));
		let error = Options::default()
			.for_project(&jpath)
			.expect_err("this Tanka is too old for it");
		assert!(
			error
				.to_string()
				.contains("does not satisfy the version required by the project: '>=0.99.0'"),
			"{error}"
		);
	}

	#[test]
	fn a_project_constraint_masterminds_cannot_read_is_refused() {
		let (_directory, jpath) = project(Some("spec:\n  expectVersions:\n    tanka: nonsense\n"));
		let error = Options::default()
			.for_project(&jpath)
			.expect_err("that is not a constraint");
		assert!(
			error
				.to_string()
				.contains("parsing version constraint: 'improper constraint: nonsense'"),
			"{error}"
		);
	}

	/// Including the `||` alternatives that are why this goes through
	/// `rtk-masterminds` rather than the `semver` crate.
	#[test]
	fn a_project_constraint_this_tanka_satisfies_is_accepted() {
		for constraint in [">=0.30.0", ">= 0.0.0 || < 0.0.0", "0.38.x", "^0.1.2"] {
			let (_directory, jpath) = project(Some(&format!(
				"spec:\n  expectVersions:\n    tanka: \"{constraint}\"\n"
			)));
			Options::default()
				.for_project(&jpath)
				.unwrap_or_else(|error| panic!("{constraint:?} should be satisfied: {error}"));
		}
	}

	/// A project naming a helm it has not got is refused. Skipped where there is
	/// no helm to ask, as the helm golden fixtures are.
	#[test]
	fn a_project_expecting_another_helm_is_refused() {
		let Ok(installed) = rtk_jsonnet_helm::installed_helm_major_version() else {
			return;
		};
		let unwanted = if installed == 3 { 4 } else { 3 };

		let (_directory, jpath) = project(Some(&format!(
			"spec:\n  expectVersions:\n    helm: {unwanted}\n"
		)));
		let error = Options::default()
			.for_project(&jpath)
			.expect_err("that helm is not installed");
		assert!(
			error.to_string().contains(&format!(
				"helm {installed} is installed, but the project expects helm {unwanted}"
			)),
			"{error}"
		);

		// And the helm it does have is accepted.
		let (_directory, jpath) = project(Some(&format!(
			"spec:\n  expectVersions:\n    helm: {installed}\n"
		)));
		Options::default()
			.for_project(&jpath)
			.expect("the installed helm is what was asked for");
	}

	/// A project that named no helm is never made to wait for one. Verified by
	/// hand with `RTK_HELM_PATH` pointing at nothing: the export still runs,
	/// because helm is only asked when an expectation was declared.
	#[test]
	fn a_project_naming_no_helm_does_not_ask_for_one() {
		let (_directory, jpath) = project(Some("spec:\n  maxStackDepth: 42\n"));
		let options = Options::default()
			.for_project(&jpath)
			.expect("no helm expectation to check");
		assert!(
			options
				.rc
				.spec
				.expect_versions
				.as_ref()
				.and_then(|versions| versions.helm)
				.is_none()
		);
	}

	#[test]
	fn a_projects_configuration_overrides_an_environments_preference() {
		let mut options = Options::default();
		options.rc.spec.jsonnet_implementation = Some(
			serde_json::from_str(
				r#"{ "type": "jrsonnet", "flags": { "outputFormat.floats": "go-jsonnet" } }"#,
			)
			.expect("a valid implementation config"),
		);

		let formatting = formatting_of(
			&Engine::new(options),
			Some(&environment_spec(Some("binary:/usr/local/bin/jrsonnet"))),
		);

		// The project named a format outright, so that is the one used, however
		// the environment would have been formatted otherwise.
		assert_eq!(formatting["floats"], "0.59999999999999998");

		// Only what it named, though. The rest still follows the environment.
		assert_eq!(formatting["yamlDoc"], "a: b");
	}

	fn choosing(implementation: JsonnetImplementation) -> Options {
		let mut options = Options::default();
		options.rc.spec.jsonnet_implementation = Some(
			rtk_spec::canonical::JsonentImplementationOrConfig::JsonnetImplementation(
				implementation,
			),
		);
		options
	}

	/// Which implementation an evaluator would pick, without initializing it.
	fn selected(options: Options, environment: Option<&EnvironmentSpec>) -> JsonnetImplementation {
		Engine::new(options)
			.create_evaluator_for(environment)
			.selected_implementation()
			.map(JsonentImplementationOrConfig::implementation)
			.cloned()
			.unwrap_or_default()
	}

	#[test]
	fn nothing_asked_for_is_jrsonnet() {
		assert_eq!(
			selected(Options::default(), None),
			JsonnetImplementation::Jrsonnet
		);
		assert_eq!(
			selected(Options::default(), Some(&environment_spec(None))),
			JsonnetImplementation::Jrsonnet
		);
	}

	/// Most specific first: the command line, then the project's `tkrc.yaml`,
	/// then the environment's `exportJsonnetImplementation`.
	#[test]
	fn go_jsonnet_is_chosen_by_the_most_specific_request() {
		use JsonnetImplementation::{GoJsonnet, Jrsonnet, Reference};

		// Both of the environment's spellings select it on their own.
		for spelling in ["go", "go-jsonnet"] {
			assert_eq!(
				selected(Options::default(), Some(&environment_spec(Some(spelling)))),
				GoJsonnet,
				"{spelling}"
			);
		}

		// A project's choice beats the environment's, either way round.
		let (_directory, jpath) = project(Some("spec:\n  jsonnetImplementation: go\n"));
		let project_go = Options::default().for_project(&jpath).unwrap();
		assert_eq!(selected(project_go.clone(), None), GoJsonnet);
		assert_eq!(
			selected(project_go, Some(&environment_spec(Some("c++")))),
			GoJsonnet
		);
		let (_directory, jpath) = project(Some("spec:\n  jsonnetImplementation: jrsonnet\n"));
		let project_jrsonnet = Options::default().for_project(&jpath).unwrap();
		assert_eq!(
			selected(project_jrsonnet, Some(&environment_spec(Some("go")))),
			Jrsonnet
		);

		// And the command line beats the project's, either way round.
		let (_directory, jpath) = project(Some("spec:\n  jsonnetImplementation: c++\n"));
		let cli_go = choosing(GoJsonnet).for_project(&jpath).unwrap();
		assert_eq!(
			selected(cli_go, Some(&environment_spec(Some("jrsonnet")))),
			GoJsonnet
		);
		let (_directory, jpath) = project(Some("spec:\n  jsonnetImplementation: go-jsonnet\n"));
		let cli_reference = choosing(Reference).for_project(&jpath).unwrap();
		assert_eq!(
			selected(cli_reference, Some(&environment_spec(Some("go")))),
			Reference
		);
	}

	/// Asking for go-jsonnet in a build without it is an error saying how to
	/// get it, from wherever it was asked for — never jrsonnet in disguise.
	#[cfg(not(feature = "go-jsonnet"))]
	#[test]
	fn go_jsonnet_in_a_build_without_it_is_refused() {
		let refused = |result: Result<Evaluation, Error>| match result {
			Err(error @ Error::Go(rtk_jsonnet_go::Error::Unavailable)) => {
				assert!(
					error.to_string().contains("--features go-jsonnet"),
					"{error}"
				);
			}
			Err(error) => panic!("the wrong error: {error}"),
			Ok(evaluation) => panic!("evaluated anyway: {evaluation:?}"),
		};

		let engine = Engine::new(choosing(JsonnetImplementation::GoJsonnet));
		refused(engine.create_evaluator().evaluate_snippet("1"));
		let mut evaluator = engine.create_evaluator();
		assert!(matches!(
			engine.options().apply(&mut evaluator),
			Err(Error::Go(rtk_jsonnet_go::Error::Unavailable))
		));

		let engine = Engine::new(Options::default());
		let environment = environment_spec(Some("go-jsonnet"));
		refused(
			engine
				.create_evaluator_for(Some(&environment))
				.evaluate_snippet("1"),
		);

		// Refusing it leaves nothing behind that would quietly stand in later.
		let implementations = engine.0.implementations.read().unwrap();
		assert!(implementations.go.is_none());
		drop(implementations);
	}

	#[cfg(feature = "go-jsonnet")]
	fn go_engine() -> Engine {
		Engine::new(choosing(JsonnetImplementation::GoJsonnet))
	}

	#[cfg(feature = "go-jsonnet")]
	#[test]
	fn go_jsonnet_evaluates_values_and_fails_eagerly() {
		let evaluation = go_engine()
			.create_evaluator()
			.evaluate_snippet(r#"{ label: "hello", items: [false, 2], hidden:: error "hidden" }"#)
			.unwrap();
		assert!(matches!(
			evaluation,
			Evaluation::Eager(EagerValue {
				implementation: EagerImplementation::Go,
				..
			})
		));
		let value = evaluation.into_value();
		let object = value.as_object().unwrap();
		assert_eq!(object.field_names(Hidden::Include).len(), 2);
		assert!(object.get("hidden", Hidden::Include).unwrap().is_none());
		assert_eq!(
			object
				.get_or_bail("label", Hidden::Skip)
				.unwrap()
				.as_str()
				.as_deref(),
			Some("hello")
		);
		let items: Vec<_> = object
			.get_or_bail("items", Hidden::Skip)
			.unwrap()
			.into_array()
			.unwrap()
			.into_values()
			.map(|value| value.unwrap().manifest().unwrap())
			.collect();
		assert_eq!(items, ["false", "2"]);
		assert!(
			object
				.get_or_bail("absent", Hidden::Skip)
				.unwrap_err()
				.to_string()
				.contains("no such field: absent")
		);

		let error = go_engine()
			.create_evaluator()
			.evaluate_snippet(r#"{ ok: 1, bad: error "eager" }"#)
			.unwrap_err()
			.to_string();
		assert!(error.starts_with("RUNTIME ERROR: eager\n"), "{error}");
	}

	#[cfg(feature = "go-jsonnet")]
	#[test]
	fn go_jsonnet_evaluates_files_with_the_engines_bindings() {
		let directory = tempfile::tempdir().unwrap();
		let file = directory.path().join("main.jsonnet");
		fs::write(
			&file,
			"function(who) { hello: who, from: std.extVar('from') }",
		)
		.unwrap();

		let mut options = choosing(JsonnetImplementation::GoJsonnet);
		options.ext_variables.insert("from".into(), "rtk".into());
		options
			.top_level_arguments
			.insert("who".into(), "world".into());
		let engine = Engine::new(options);
		let mut evaluator = engine.create_evaluator();
		engine.options().apply(&mut evaluator).unwrap();
		assert_eq!(
			serde_json::to_value(evaluator.evaluate_file(&file).unwrap()).unwrap(),
			serde_json::json!({ "from": "rtk", "hello": "world" })
		);
	}

	/// Tanka's native functions reach go-jsonnet through the same plugins
	/// every other implementation gets, compound arguments included.
	/// `rtkMemoize` does not: tk has no such function.
	#[cfg(feature = "go-jsonnet")]
	#[test]
	fn go_jsonnet_has_tankas_native_functions_but_not_rtk_memoize() {
		let natives = r#"{
			sha256: std.native("sha256")("foo"),
			parsed: std.native("parseYaml")("a: [1, 2]\n---\nb: c\n"),
			json: std.native("parseJson")('{"x": [true, null, 1.5]}'),
			yaml: std.native("manifestYamlFromJson")('{"k": [1, {"n": null}]}'),
			jsonOut: std.native("manifestJsonFromJson")('{"k": 1}', 2),
			matches: std.native("regexMatch")("^a+$", "aaa"),
			substituted: std.native("regexSubst")("a(b)", "xabx", "${1}"),
			escaped: std.native("escapeStringRegex")("a.b*"),
			hasKustomize: std.native("kustomizeBuild") != null,
			hasHelm: std.native("helmTemplate") != null,
		}"#;
		let go = evaluate_as(&go_engine(), None, natives);
		assert_eq!(
			go["sha256"],
			"2c26b46b68ffc68ff99b453c1d30413413422d706483bfa0f98a5e886266e7ae"
		);
		assert_eq!(go["yaml"], "k:\n    - 1\n    - n: null\n");
		assert_eq!(go["hasHelm"], true);
		// The same plugins answer under jrsonnet, whose answers the golden
		// fixtures hold to tk's.
		assert_eq!(
			go,
			evaluate_as(&Engine::new(Options::default()), None, natives)
		);
		assert_eq!(
			evaluate_as(&go_engine(), None, r#"std.native("rtkMemoize") == null"#),
			serde_json::json!(true)
		);

		let mut evaluator = go_engine().create_evaluator();
		struct JrsonnetOnly;
		impl Function<JrsonnetEvaluator> for JrsonnetOnly {
			fn argv(&self) -> (usize, Option<usize>) {
				(0, None)
			}
			fn call(
				&self,
				_: &JrsonnetEvaluator,
				_: <JrsonnetEvaluator as rtk_jsonnet_core::Evaluator>::Arguments,
			) -> Result<rtk_jsonnet_jrsonnet::Value, JrsonnetEvaluatorError> {
				unreachable!()
			}
		}
		assert!(matches!(
			evaluator.with_native_function("custom", JrsonnetOnly),
			Err(Error::JrsonnetNativeOnEager(EagerImplementation::Go))
		));
		assert!(matches!(
			go_engine().create_evaluator().jrsonnet_context(),
			Err(Error::JrsonnetContextOnEager(EagerImplementation::Go))
		));
	}

	#[cfg(feature = "go-jsonnet")]
	#[test]
	fn go_jsonnet_honours_disable_native_functions() {
		let (_directory, jpath) = project(Some(
			"spec:\n  jsonnetImplementation: go\n  disableNativeFunctions: true\n",
		));
		let engine = Engine::new(Options::default().for_project(&jpath).unwrap());
		assert_eq!(
			evaluate_as(&engine, None, r#"std.native("sha256") == null"#),
			serde_json::json!(true)
		);
	}

	/// An implementation chosen on the command line or in `tkrc.yaml` beats
	/// the one an environment asks for. When that environment asked for
	/// jrsonnet, or a jrsonnet binary, it still loses Tanka's native functions,
	/// exactly as it would have had it got its wish: it may be written to
	/// notice their absence. What it does not get is jrsonnet's formatting,
	/// which only jrsonnet can give it. Any other binary asked for is simply
	/// overridden.
	fn assert_an_explicit_choice_beats_the_environments(
		engine: &Engine,
		own_floats: &str,
		has_memoize: bool,
	) {
		for asking_for_jrsonnet in ["jrsonnet", "binary:/usr/local/bin/jrsonnet"] {
			assert_eq!(
				formatting_of(engine, Some(&environment_spec(Some(asking_for_jrsonnet)))),
				serde_json::json!({
					"floats": own_floats,
					"memoizeMissing": true,
					"nativeFunctionsMissing": true,
					"yamlDoc": "a: \"b\"",
					"yamlStream": "---\n\n...\n",
				}),
				"{asking_for_jrsonnet}"
			);
		}
		assert_eq!(
			formatting_of(
				engine,
				Some(&environment_spec(Some("binary:/usr/local/bin/jsonnet")))
			),
			serde_json::json!({
				"floats": own_floats,
				"memoizeMissing": !has_memoize,
				"nativeFunctionsMissing": false,
				"yamlDoc": "a: \"b\"",
				"yamlStream": "---\n\n...\n",
			})
		);
	}

	#[test]
	fn the_reference_interpreter_chosen_explicitly_beats_the_environments_choice() {
		let Some(engine) = reference_engine() else {
			return;
		};
		assert_an_explicit_choice_beats_the_environments(&engine, "0.59999999999999998", true);
	}

	/// The same rule as for the reference interpreter, in the same position.
	#[cfg(feature = "go-jsonnet")]
	#[test]
	fn go_jsonnet_chosen_explicitly_beats_the_environments_choice() {
		assert_an_explicit_choice_beats_the_environments(
			&go_engine(),
			"0.59999999999999998",
			false,
		);
	}

	#[cfg(feature = "go-jsonnet")]
	#[test]
	fn go_jsonnet_transfers_raw_environment_data_and_refuses_anyone_elses() {
		use rtk_spec::canonical::Environment;

		let snippet = r#"{
			apiVersion: "tanka.dev/v1alpha1", kind: "Environment",
			metadata: { name: "demo" }, spec: { namespace: "demo" },
			data: { resources: [{ kind: "ConfigMap", apiVersion: "v1" }] },
		}"#;
		let go = go_engine()
			.create_evaluator()
			.evaluate_snippet(snippet)
			.unwrap()
			.into_value();
		let environment: Environment<'_, RawEvaluationValue> = go.clone().deserialize().unwrap();
		assert_eq!(environment.metadata.name.as_deref(), Some("demo"));
		let data = go.attach(environment.data).unwrap();
		assert_eq!(
			data.as_object()
				.unwrap()
				.get_or_bail("resources", Hidden::Skip)
				.unwrap()
				.as_array()
				.unwrap()
				.into_values()
				.count(),
			1
		);
		assert!(go.attach(RawEvaluationValue::default()).unwrap().is_null());

		let jrsonnet = Engine::new(Options::default())
			.create_evaluator()
			.evaluate_snippet(snippet)
			.unwrap()
			.into_value();
		let from_jrsonnet: Environment<'_, RawEvaluationValue> =
			jrsonnet.clone().deserialize().unwrap();
		let from_go: Environment<'_, RawEvaluationValue> = go.clone().deserialize().unwrap();
		assert!(matches!(
			go.attach(from_jrsonnet.data),
			Err(Error::ForeignRawValue)
		));
		assert!(matches!(
			jrsonnet.attach(from_go.data),
			Err(Error::ForeignRawValue)
		));

		// Nor does a reference value attach to a go-jsonnet evaluation, though
		// both are plain JSON.
		if let Some(reference) = reference_engine() {
			let reference = reference
				.create_evaluator()
				.evaluate_snippet(snippet)
				.unwrap()
				.into_value();
			let from_reference: Environment<'_, RawEvaluationValue> =
				reference.clone().deserialize().unwrap();
			let from_go: Environment<'_, RawEvaluationValue> = go.clone().deserialize().unwrap();
			assert!(matches!(
				go.attach(from_reference.data),
				Err(Error::ForeignRawValue)
			));
			assert!(matches!(
				reference.attach(from_go.data),
				Err(Error::ForeignRawValue)
			));
		}
	}

	#[cfg(feature = "go-jsonnet")]
	#[test]
	fn go_jsonnet_honours_the_max_stack() {
		let recurses = |max_stack: Option<usize>| {
			let engine = Engine::new(Options {
				max_stack,
				..choosing(JsonnetImplementation::GoJsonnet)
			});
			let mut evaluator = engine.create_evaluator();
			engine.options().apply(&mut evaluator).unwrap();
			evaluator
				.evaluate_snippet("local f(n) = if n == 0 then 0 else f(n - 1) + 1; f(300)")
				.is_ok()
		};
		assert!(recurses(None), "go-jsonnet's default is tk's");
		assert!(!recurses(Some(200)));
		assert!(recurses(Some(500)));
	}

	#[test]
	fn calls_a_top_level_function_even_with_no_arguments_to_pass_it() {
		// Whether an entrypoint has to be called is a question about the
		// entrypoint, not about whether anything was passed to it: one that takes
		// nothing but defaults still has to be called to get an environment out
		// of it.
		let evaluation = Engine::new(Options::default())
			.create_evaluator()
			.evaluate_snippet(r#"function(who = "world") { hello: who }"#)
			.unwrap();

		assert_eq!(
			serde_json::to_value(evaluation).unwrap(),
			serde_json::json!({ "hello": "world" })
		);
	}

	#[test]
	fn recurses_as_deeply_as_tk_allows() {
		fn recurses(max_stack: Option<usize>) -> bool {
			let engine = Engine::new(Options {
				max_stack,
				..Options::default()
			});
			let mut evaluator = engine.create_evaluator();
			engine.options().apply(&mut evaluator).unwrap();

			evaluator
				.evaluate_snippet("local f(n) = if n == 0 then 0 else f(n - 1) + 1; f(300)")
				.is_ok()
		}

		// The evaluator's own default is lower than the one tk gives an
		// environment, and environments are written against tk's.
		assert!(recurses(None), "the default depth is shallower than tk's");

		// Asked for a depth outright, that is the depth, in either direction.
		assert!(!recurses(Some(200)));
		assert!(recurses(Some(500)));
	}

	#[test]
	fn honors_top_level_native_function_disable() {
		let mut options = Options::default();
		options.rc.spec.disable_native_functions = true;
		let engine = Engine::new(options);
		for snippet in [
			r#"std.native("sha256")("foo")"#,
			r#"std.native("rtkMemoize")("disabled", 1)"#,
		] {
			assert!(engine.create_evaluator().evaluate_snippet(snippet).is_err());
		}
	}

	#[test]
	fn lazily_traverses_native_function_values_with_their_context() {
		let value = Engine::new(Options::default())
			.create_evaluator()
			.evaluate_snippet(
				r#"{
					array: [std.native("sha256")("array")],
					object: { value: std.native("sha256")("object") },
				}"#,
			)
			.unwrap()
			.into_value();
		let object = value.into_object().expect("an object");

		let array = object
			.get_or_bail("array", Hidden::Skip)
			.unwrap()
			.into_array()
			.expect("an array");
		let array_value: String = array
			.into_values()
			.next()
			.expect("an element")
			.unwrap()
			.deserialize()
			.unwrap();
		assert_eq!(
			array_value,
			"dbe42cc09c16704aa3d60127c60b4e1646fc6da1d4764aa517de053e65a663d7"
		);

		let nested = object
			.get_or_bail("object", Hidden::Skip)
			.unwrap()
			.into_object()
			.expect("an object");
		let object_value: String = nested
			.get_or_bail("value", Hidden::Skip)
			.unwrap()
			.deserialize()
			.unwrap();
		assert_eq!(
			object_value,
			"2958d416d08aa5a472d7b509036cb7eafd542add84527e66a145ea64cb4cdc75"
		);
	}

	#[test]
	fn lists_object_field_names_without_forcing_values() {
		let value = Engine::new(Options::default())
			.create_evaluator()
			.evaluate_snippet(r#"{ broken: error "forced", item10: 10, item2: 2, tucked:: 3 }"#)
			.unwrap()
			.into_value();
		let object = value.as_object().expect("an object");

		let names = |hidden| {
			object
				.field_names(hidden)
				.iter()
				.map(ToString::to_string)
				.collect::<Vec<String>>()
		};

		assert_eq!(names(Hidden::Skip), ["broken", "item10", "item2"]);
		assert_eq!(
			names(Hidden::Include),
			["broken", "item10", "item2", "tucked"]
		);
		assert_eq!(
			object
				.get_or_bail("item2", Hidden::Skip)
				.unwrap()
				.as_number(),
			Some(2.0)
		);
	}

	#[test]
	fn captures_environment_data_lazily_and_manifests_it_after_attaching() {
		use rtk_spec::canonical::Environment;

		let value = Engine::new(Options::default())
			.create_evaluator()
			.evaluate_snippet(
				r#"{
					apiVersion: "tanka.dev/v1alpha1",
					kind: "Environment",
					metadata: { name: "environments/demo" },
					spec: { namespace: "demo" },
					data: {
						big: 1e100,
						lazy: { nested: 2 + 3 },
					},
				}"#,
			)
			.unwrap()
			.into_value();

		// Deserializing the environment captures `data` without walking it.
		let environment: Environment<'_, RawEvaluationValue> = value.clone().deserialize().unwrap();
		assert_eq!(
			environment.metadata.name.as_deref(),
			Some("environments/demo")
		);

		// Re-attached to its evaluation, the captured value is walkable and
		// manifests the way tk would print it.
		let data = value.attach(environment.data).unwrap();
		let object = data.into_object().expect("an object");
		assert_eq!(
			object
				.get_or_bail("lazy", Hidden::Skip)
				.unwrap()
				.manifest()
				.unwrap(),
			"{\n    \"nested\": 5\n}"
		);
		assert_eq!(
			serde_json::from_str::<serde_json::Value>(
				&object
					.get_or_bail("big", Hidden::Skip)
					.unwrap()
					.manifest()
					.unwrap()
			)
			.unwrap()
			.as_f64(),
			Some(1e100)
		);
	}
}
