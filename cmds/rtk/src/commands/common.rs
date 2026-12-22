//! Utilities for command handlers.

use std::{
	fmt,
	io::{self, ErrorKind, Write},
	path::{Path, PathBuf},
	str::FromStr,
};

use anyhow::{Context, Result};
use clap::{Args, ValueEnum};
use rtk_environments::export::{Error as EnvironmentError, Targets};
use rtk_spec::canonical::{EnvironmentSpec, JsonentImplementationOrConfig, JsonnetImplementation};
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::k8s::{
	client::ClusterConnection,
	diff::{DiffEngine, DiffStrategy},
};

#[derive(Clone, Debug, Default)]
pub enum EvaluatorImplementation {
	/// tk's own default, spelled out. rtk has no go-jsonnet, and asking for
	/// tk's default is taken as asking for rtk's: no preference at all, so the
	/// project's configuration still applies.
	Go,
	Reference,
	#[default]
	Jrsonnet,
	Binary(PathBuf),
}

impl EvaluatorImplementation {
	/// The preference this choice puts in the options, if it expresses one.
	pub(crate) fn rc_implementation(&self) -> Option<JsonentImplementationOrConfig> {
		let implementation = match self {
			Self::Go => return None,
			Self::Reference => JsonnetImplementation::Reference,
			Self::Jrsonnet => JsonnetImplementation::Jrsonnet,
			Self::Binary(path) => JsonnetImplementation::Binary(path.clone()),
		};
		Some(JsonentImplementationOrConfig::JsonnetImplementation(
			implementation,
		))
	}
}

impl fmt::Display for EvaluatorImplementation {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Go => formatter.write_str("go"),
			Self::Reference => formatter.write_str("reference"),
			Self::Jrsonnet => formatter.write_str("jrsonnet"),
			Self::Binary(path) => write!(formatter, "binary:{}", path.display()),
		}
	}
}

impl FromStr for EvaluatorImplementation {
	type Err = anyhow::Error;

	fn from_str(value: &str) -> Result<Self, Self::Err> {
		match value {
			"go" | "go-jsonnet" => {
				tracing::warn!(
					"rtk has no go-jsonnet implementation; --jsonnet-implementation {value} \
					 uses the project's configured implementation, or jrsonnet"
				);
				Ok(Self::Go)
			}
			"c++" | "cxx" | "reference" => Ok(Self::Reference),
			"jrsonnet" => Ok(Self::Jrsonnet),
			value if value.starts_with("binary:") && value.len() > "binary:".len() => {
				Ok(Self::Binary(value["binary:".len()..].into()))
			}
			_ => anyhow::bail!(
				"invalid value '{value}': expected 'go', 'c++', 'reference', 'jrsonnet' or 'binary:<path>'"
			),
		}
	}
}

pub struct EvaluatedManifests {
	pub spec: Option<EnvironmentSpec>,
	pub environment_label: Option<String>,
	pub manifests: Vec<serde_json::Value>,
	pub targets: Targets,
}

/// Evaluate and fully process manifests before they cross into async Kubernetes
/// work. Evaluated Jsonnet values are dropped in this function.
///
/// Takes the engine rather than building one, so that a command looking at
/// several environments looks at them through the same one. The engine carries
/// the Helm render cache, and building one per environment meant a chart shared
/// by twenty environments was rendered twenty times.
pub fn evaluate_manifests(
	engine: &rtk_environments::Engine,
	path: &Path,
	name: Option<&str>,
	targets: &[String],
) -> Result<EvaluatedManifests> {
	let environment = engine.load_single(path, name).map_err(environment_error)?;
	let targets = Targets::compile(targets).map_err(environment_error)?;
	let manifests = engine
		.manifests_with_targets(&environment, &targets)
		.map_err(environment_error)?;
	Ok(EvaluatedManifests {
		spec: environment.spec().cloned(),
		environment_label: environment.environment_label(),
		manifests,
		targets,
	})
}

/// The engine a command evaluates through.
///
/// One per process: the Helm render cache lives on it, so everything a command
/// evaluates should go through the same one.
pub fn engine(jsonnet: rtk_jsonnet::Options) -> rtk_environments::Engine {
	rtk_environments::Engine::new(rtk_jsonnet::Engine::new(jsonnet))
}

pub(crate) fn environment_error(error: EnvironmentError) -> anyhow::Error {
	anyhow::anyhow!(error.report())
}

pub(crate) fn parse_inject_label(input: &str) -> Result<(String, String), String> {
	use std::sync::LazyLock;

	static LABEL_NAME: LazyLock<regex::Regex> = LazyLock::new(|| {
		regex::Regex::new(r"\A[A-Za-z0-9](?:[A-Za-z0-9_.-]*[A-Za-z0-9])?\z").unwrap()
	});
	static DNS_SUBDOMAIN: LazyLock<regex::Regex> = LazyLock::new(|| {
		regex::Regex::new(
			r"\A[a-z0-9](?:[a-z0-9-]*[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]*[a-z0-9])?)*\z",
		)
		.unwrap()
	});

	let (key, value) = input
		.split_once('=')
		.ok_or_else(|| format!("argument has wrong format: `{input}`. Expected `key=value`"))?;
	let name = if let Some((prefix, name)) = key.split_once('/') {
		if prefix.len() > 253 || !DNS_SUBDOMAIN.is_match(prefix) {
			return Err(format!(
				"invalid label key in `{input}`: expected a DNS subdomain prefix"
			));
		}
		name
	} else {
		key
	};
	if name.len() > 63 || !LABEL_NAME.is_match(name) {
		return Err(format!("invalid label key in `{input}`"));
	}
	if !value.is_empty() && (value.len() > 63 || !LABEL_NAME.is_match(value)) {
		return Err(format!("invalid label value in `{input}`"));
	}
	Ok((key.to_owned(), value.to_owned()))
}

/// Common Jsonnet evaluator arguments shared across commands.
#[derive(Args)]
pub struct JsonnetArgs {
	/// Set code value of extVar (Format: key=<code>)
	#[arg(long, value_parser = JsonnetArgs::parse_key_value)]
	pub ext_code: Vec<(Box<str>, Box<str>)>,

	/// Set string value of extVar (Format: key=value)
	#[arg(short = 'V', long, value_parser = JsonnetArgs::parse_key_value)]
	pub ext_str: Vec<(Box<str>, Box<str>)>,

	/// Jsonnet implementation to use (c++, jrsonnet, or binary:<path>); defaults to the project's configuration. `go` is accepted for tk compatibility and expresses no preference
	#[arg(long = "jsonnet-implementation")]
	pub implementation: Option<EvaluatorImplementation>,

	/// Cache helmTemplate results across runs in each project's `target/helm` directory
	///
	/// Declared here rather than on one command, so that anything which
	/// evaluates Jsonnet can reuse a chart it already rendered — a diff or a show
	/// benefits from it exactly as an export does.
	#[arg(long)]
	pub helm_cache: bool,

	/// Jsonnet VM max stack. Increase this if you get: max stack frames exceeded
	///
	/// Uses the project's configured limit or the interpreter's default when
	/// omitted.
	#[arg(long)]
	pub max_stack: Option<usize>,

	/// Set code value of top level function (Format: key=<code>)
	#[arg(long, value_parser = JsonnetArgs::parse_key_value)]
	pub tla_code: Vec<(Box<str>, Box<str>)>,

	/// Set string value of top level function (Format: key=value)
	#[arg(short = 'A', long, value_parser = JsonnetArgs::parse_key_value)]
	pub tla_str: Vec<(Box<str>, Box<str>)>,
}

impl JsonnetArgs {
	/// The options for the Jsonnet engine the exporter evaluates with.
	pub fn into_options(self) -> rtk_jsonnet::Options {
		self.options()
	}

	pub fn options(&self) -> rtk_jsonnet::Options {
		let mut options = rtk_jsonnet::Options {
			ext_code: self.ext_code.iter().cloned().collect(),
			ext_variables: self.ext_str.iter().cloned().collect(),
			top_level_arguments: self.tla_str.iter().cloned().collect(),
			top_level_code: self.tla_code.iter().cloned().collect(),
			helm_cache: self.helm_cache,
			max_stack: self.max_stack,
			..rtk_jsonnet::Options::default()
		};
		options.rc.spec.jsonnet_implementation = self
			.implementation
			.as_ref()
			.and_then(EvaluatorImplementation::rc_implementation);
		options
	}
}

impl JsonnetArgs {
	/// Parse a `key=value` CLI argument into a `(Box<str>, Box<str>)` tuple.
	pub fn parse_key_value(s: &str) -> Result<(Box<str>, Box<str>), String> {
		let (k, v) = s
			.split_once('=')
			.ok_or_else(|| format!("invalid key=value pair: no '=' in '{s}'"))?;
		Ok((k.into(), v.into()))
	}
}

/// Warn about unimplemented CLI arguments that are accepted for Tanka compatibility
/// but don't do anything in Rustanka.
pub struct UnimplementedArgs<'a> {
	pub cache_envs: Option<&'a [String]>,
	pub cache_path: Option<&'a Option<PathBuf>>,
	pub mem_ballast_size_bytes: Option<&'a Option<i64>>,
}

impl<'a> UnimplementedArgs<'a> {
	/// Log warnings for any unimplemented arguments that were provided.
	pub fn warn_if_set(&self) {
		if let Some(envs) = self.cache_envs {
			if !envs.is_empty() {
				warn!("--cache-envs is unimplemented in rtk and has no effect");
			}
		}

		if let Some(Some(_)) = self.cache_path {
			warn!("--cache-path is unimplemented in rtk and has no effect");
		}

		if let Some(Some(_)) = self.mem_ballast_size_bytes {
			warn!("--mem-ballast-size-bytes is unimplemented in rtk and has no effect");
		}
	}
}

/// A writer wrapper that silently handles broken pipe errors.
///
/// When the underlying writer returns a broken pipe error (EPIPE), this wrapper
/// converts it to a successful write. This allows commands to exit cleanly when
/// output is piped to a process that closes early (e.g., `rtk eval . | head -1`).
pub struct BrokenPipeGuard<W> {
	inner: W,
}

impl<W> BrokenPipeGuard<W> {
	pub fn new(inner: W) -> Self {
		Self { inner }
	}
}

impl<W: Write> Write for BrokenPipeGuard<W> {
	fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
		match self.inner.write(buf) {
			Err(e) if e.kind() == ErrorKind::BrokenPipe => Ok(buf.len()),
			other => other,
		}
	}

	fn flush(&mut self) -> io::Result<()> {
		match self.inner.flush() {
			Err(e) if e.kind() == ErrorKind::BrokenPipe => Ok(()),
			other => other,
		}
	}
}

/// Prompt the user for confirmation with a custom prompt.
pub fn prompt_confirmation(prompt: &str) -> Result<bool> {
	eprint!("\n{} [y/N]: ", prompt);
	std::io::stderr().flush()?;

	let mut input = String::new();
	std::io::stdin().read_line(&mut input)?;

	let input = input.trim().to_lowercase();
	Ok(input == "y" || input == "yes")
}

/// Auto-approve settings for apply and prune commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AutoApprove {
	/// Always require manual approval.
	#[default]
	Never,

	/// Always auto-approve without prompting.
	Always,

	/// Auto-approve only if there are no changes (no-op).
	IfNoChanges,
}

impl fmt::Display for AutoApprove {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			AutoApprove::Never => write!(f, "never"),
			AutoApprove::Always => write!(f, "always"),
			AutoApprove::IfNoChanges => write!(f, "if-no-changes"),
		}
	}
}

/// Get or create a cluster connection from the spec.
///
/// If a connection is already provided, returns it. Otherwise, creates
/// a new connection from the spec.
pub async fn get_or_create_connection(
	connection: Option<ClusterConnection>,
	spec: Option<&EnvironmentSpec>,
) -> Result<ClusterConnection> {
	match connection {
		Some(conn) => Ok(conn),
		None => {
			let spec_for_connection = spec.cloned().unwrap_or_default();
			tracing::debug!("connecting to Kubernetes cluster");
			let conn = ClusterConnection::from_spec(&spec_for_connection)
				.await
				.context("connecting to Kubernetes cluster")?;
			tracing::debug!(
				cluster = %conn.cluster_identifier(),
				server_version = %format!("{}.{}", conn.server_version().major, conn.server_version().minor),
				"connected to cluster"
			);
			Ok(conn)
		}
	}
}

/// Validate the dry-run option value.
///
/// Returns an error if the value is not one of: "", "none", "client", "server".
pub fn validate_dry_run(dry_run: Option<&str>) -> Result<()> {
	if let Some(value) = dry_run {
		match value {
			"" | "none" | "client" | "server" => {}
			_ => {
				anyhow::bail!("--dry-run must be either: \"\", \"none\", \"server\" or \"client\"")
			}
		}
	}
	Ok(())
}

/// Create a multi-threaded tokio runtime.
pub fn create_tokio_runtime() -> Result<tokio::runtime::Runtime> {
	tokio::runtime::Builder::new_multi_thread()
		.enable_all()
		.build()
		.context("creating tokio runtime")
}

/// Configuration for setting up a diff engine.
pub struct DiffEngineConfig<'a> {
	/// Connection to the Kubernetes cluster.
	pub connection: &'a ClusterConnection,
	/// Optional spec for strategy selection.
	pub spec: Option<&'a EnvironmentSpec>,
	/// Manifests to diff against.
	pub manifests: &'a [serde_json::Value],
	/// Whether to enable prune detection.
	pub with_prune: bool,
	/// Optional override for diff strategy.
	pub diff_strategy_override: Option<DiffStrategy>,
	/// The apply strategy in force, when this diff precedes an apply.
	///
	/// tk defaults the diff to server-side whenever the apply is, and decides
	/// that from the strategy it resolved rather than from the spec alone.
	pub apply_strategy: Option<&'a str>,
}

/// Result of setting up a diff engine.
pub struct DiffEngineSetup {
	/// The configured diff engine.
	pub engine: DiffEngine,
	/// The diff strategy being used.
	pub strategy: DiffStrategy,
	/// The default namespace for resources.
	pub default_namespace: String,
}

/// Set up a diff engine with strategy and namespace resolution.
///
/// This consolidates the common pattern of:
/// 1. Determining diff strategy from override, spec, or default
/// 2. Resolving default namespace from spec or connection
/// 3. Creating the diff engine
pub async fn setup_diff_engine(config: DiffEngineConfig<'_>) -> Result<DiffEngineSetup> {
	// Determine diff strategy
	let strategy = match config.diff_strategy_override {
		Some(strategy) => strategy,
		None => match config.spec {
			Some(spec) => DiffStrategy::from_spec(
				spec,
				config.connection.server_version(),
				config.apply_strategy,
			)?,
			None => DiffStrategy::Native,
		},
	};
	tracing::debug!(strategy = %strategy, "using diff strategy");

	// Get default namespace from spec or connection
	let default_namespace = config
		.spec
		.map(|s| s.namespace().to_owned())
		.unwrap_or_else(|| config.connection.default_namespace().to_string());

	// Create diff engine
	let engine = DiffEngine::new(
		config.connection.clone(),
		strategy,
		default_namespace.clone(),
		config.manifests,
		config.with_prune,
	)
	.await
	.context("creating diff engine")?;

	Ok(DiffEngineSetup {
		engine,
		strategy,
		default_namespace,
	})
}

#[cfg(test)]
mod tests {
	use clap::Parser;

	use super::*;

	#[derive(Parser)]
	struct Cli {
		#[command(flatten)]
		jsonnet: JsonnetArgs,
	}

	#[test]
	fn implementation_flag_reaches_options() {
		for (flag, expected) in [
			("reference", JsonnetImplementation::Reference),
			("c++", JsonnetImplementation::Reference),
			("jrsonnet", JsonnetImplementation::Jrsonnet),
			(
				"binary:/usr/local/bin/jsonnet",
				JsonnetImplementation::Binary("/usr/local/bin/jsonnet".into()),
			),
			(
				"binary:/usr/local/bin/jrsonnet",
				JsonnetImplementation::Binary("/usr/local/bin/jrsonnet".into()),
			),
		] {
			let args = Cli::try_parse_from(["rtk", "--jsonnet-implementation", flag])
				.expect("valid implementation");
			let options = args.jsonnet.into_options();
			assert_eq!(
				options
					.rc
					.spec
					.jsonnet_implementation
					.as_ref()
					.map(JsonentImplementationOrConfig::implementation),
				Some(&expected),
				"{flag}"
			);
		}
	}

	#[test]
	fn omitted_implementation_uses_project_configuration() {
		let directory = tempfile::tempdir().unwrap();
		std::fs::write(
			directory.path().join("tkrc.yaml"),
			"spec:\n  jsonnetImplementation: jrsonnet\n",
		)
		.unwrap();
		std::fs::write(directory.path().join("main.jsonnet"), "{}").unwrap();
		let jpath =
			rtk_jsonnet::jpath::JPath::resolve(directory.path().join("main.jsonnet")).unwrap();

		let args = Cli::try_parse_from(["rtk"]).unwrap();
		let options = args.jsonnet.into_options().for_project(&jpath).unwrap();
		assert_eq!(
			options
				.rc
				.spec
				.jsonnet_implementation
				.as_ref()
				.map(JsonentImplementationOrConfig::implementation),
			Some(&JsonnetImplementation::Jrsonnet)
		);
	}

	#[test]
	fn implementation_defaults_to_project_configuration_and_rejects_unknown_values() {
		let args = Cli::try_parse_from(["rtk"]).expect("default implementation");
		assert!(args
			.jsonnet
			.options()
			.rc
			.spec
			.jsonnet_implementation
			.is_none());
		assert!(Cli::try_parse_from(["rtk", "--jsonnet-implementation", "unknown"]).is_err());
	}

	/// tk's default, spelled out, is accepted rather than refused, and is no
	/// preference at all: it neither selects a Go backend rtk does not have nor
	/// overrides what the project asked for.
	#[test]
	fn tks_default_implementation_leaves_the_choice_to_the_project() {
		let directory = tempfile::tempdir().unwrap();
		std::fs::write(
			directory.path().join("tkrc.yaml"),
			"spec:\n  jsonnetImplementation: c++\n",
		)
		.unwrap();
		std::fs::write(directory.path().join("main.jsonnet"), "{}").unwrap();
		let jpath =
			rtk_jsonnet::jpath::JPath::resolve(directory.path().join("main.jsonnet")).unwrap();

		for go in ["go", "go-jsonnet"] {
			let args = Cli::try_parse_from(["rtk", "--jsonnet-implementation", go])
				.expect("tk's default implementation");
			let options = args.jsonnet.into_options();
			assert!(options.rc.spec.jsonnet_implementation.is_none(), "{go}");
			assert_eq!(
				options
					.for_project(&jpath)
					.unwrap()
					.rc
					.spec
					.jsonnet_implementation
					.as_ref()
					.map(JsonentImplementationOrConfig::implementation),
				Some(&JsonnetImplementation::Reference),
				"{go}"
			);
		}
	}
}
