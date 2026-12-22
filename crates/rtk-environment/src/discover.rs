use std::collections::VecDeque;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rayon::iter::{ParallelBridge, ParallelIterator};
use rtk_jsonnet::jpath::JPath;
use rtk_jsonnet::{EvaluationValue, Hidden};
use rtk_spec::canonical::Environment;
use rustc_hash::{FxBuildHasher, FxHashSet};
use tracing::Level;
use walkdir::WalkDir;

use crate::engine::OwnSpec;
use crate::{Engine, Error};

/// Files that indicate a Tanka environment.
const ENV_MARKERS: &[&str] = &["spec.json", "main.jsonnet"];

const METADATA_EVAL_SCRIPT: &str = r"
local noDataEnv(object) =
  std.prune(
    if std.isObject(object)
    then
      if std.objectHas(object, 'apiVersion')
         && std.objectHas(object, 'kind')
      then
        if object.kind == 'Environment'
        then object { data+:: {} }
        else {}
      else
        std.mapWithKey(
          function(key, obj)
            noDataEnv(obj),
          object
        )
    else if std.isArray(object)
    then
      std.map(
        function(obj)
          noDataEnv(obj),
        object
      )
    else {}
  );

noDataEnv(main)
";

/// Directories to skip during discovery.
const SKIP_DIRS: &[&str] = &["vendor", "node_modules", ".git", "lib", "target"];

type DirectoryIter =
	walkdir::FilterEntry<walkdir::IntoIter, for<'a> fn(&'a walkdir::DirEntry) -> bool>;

/// Result of environment discovery.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Discovered {
	/// Path to the environment directory.
	pub path: Arc<PathBuf>,
	/// The entrypoint to evaluate, inside [`Discovered::path`].
	///
	/// Usually `main.jsonnet`, and always that when an environment was found by
	/// walking, as Tanka's recursive discovery keeps no other name. A path named
	/// on the command line may point at a file instead, and then that file is
	/// the entrypoint.
	pub entrypoint: Arc<PathBuf>,
	/// Whether this environment has a `spec.json`.
	pub is_static: bool,
	/// Whether the entrypoint evaluates to this environment and nothing else,
	/// rather than declaring it somewhere inside a larger structure.
	pub standalone: bool,
	/// The discovered environment.
	pub environment: Environment<'static>,
}

impl Discovered {
	/// The name this environment has to be selected by, if it has to be at all.
	///
	/// A file may declare several environments, in which case exporting or
	/// diffing one of them means picking it out from inside Jsonnet, by name.
	/// An environment that is the whole of what its entrypoint evaluates to — or
	/// that has a `spec.json` of its own — needs no picking out, and is better
	/// off without it: the entrypoint can then simply be evaluated, which is what
	/// it takes for one that is a function of top level arguments to be called.
	pub fn selected_by(&self) -> Option<&str> {
		if self.is_static || self.standalone {
			return None;
		}

		self.environment.metadata.name.as_deref()
	}
}

const fn assert_send<T: Send>() {}
const _: () = {
	// Directories are resolved on several threads at once, so that environments
	// can be discovered in parallel. Holding an evaluated value anywhere in here
	// would make that impossible: see `inline_environments`.
	assert_send::<Discovered>();
	assert_send::<Candidates>();
};

/// Whether a path that is itself an environment is that environment, or only
/// where to start looking for them.
///
/// Tanka draws the same line, and draws it on the command rather than on what
/// the path turns out to hold: `Peek` loads exactly the path it was given,
/// while `FindFiles` walks it and collects every entrypoint below. A project
/// with an entrypoint of its own at the root is the case that tells them apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Search {
	/// The path is the environment.
	Environment,
	/// Walk the whole tree below the path.
	Tree,
}

/// Somewhere that may hold environments, and the file to read it by.
#[derive(Clone, Debug)]
pub(crate) struct Candidate {
	pub(crate) directory: Arc<PathBuf>,
	pub(crate) entrypoint: Arc<PathBuf>,
}

/// The places that hold environments, in the order they are found.
///
/// Finding them is a filesystem walk and is cheap; working out what each one
/// declares is not, and is [`Engine::resolve_candidate`]'s job. They are
/// separate so that the expensive half can be done several at a time.
struct Candidates {
	paths: <Vec<PathBuf> as IntoIterator>::IntoIter,
	search: Search,
	directory: Option<DirectoryIter>,
	/// Entrypoints already handed out. One can be reached more than once,
	/// through a link or by being named as well as walked into.
	seen: FxHashSet<Arc<PathBuf>>,
	current_dir: Option<PathBuf>,
	span: tracing::Span,
}

impl Candidates {
	fn new(paths: Vec<PathBuf>, search: Search) -> Candidates {
		let paths_len = paths.len();
		Candidates {
			paths: paths.into_iter(),
			search,
			directory: None,
			seen: FxHashSet::with_capacity_and_hasher(paths_len, FxBuildHasher),
			current_dir: None,
			span: tracing::span!(Level::TRACE, "discover"),
		}
	}

	/// Hand out a candidate, unless its entrypoint has been handed out already.
	///
	/// Two paths naming one entrypoint are one environment; two entrypoints in
	/// one directory are not.
	fn unseen(&mut self, directory: PathBuf, entrypoint: PathBuf) -> Option<Candidate> {
		let entrypoint = Arc::new(entrypoint);
		self.seen
			.insert(Arc::clone(&entrypoint))
			.then(|| Candidate {
				directory: Arc::new(directory),
				entrypoint,
			})
	}

	/// The candidate a directory is read by, which is always `main.jsonnet`.
	fn in_directory(&mut self, directory: PathBuf) -> Option<Candidate> {
		let entrypoint = directory.join(JPath::DEFAULT_ENTRYPOINT);
		self.unseen(directory, entrypoint)
	}

	#[tracing::instrument]
	fn is_environment(path: &Path) -> bool {
		if !path.is_dir() {
			tracing::trace!(path = ?path, "path is not a directory");
			return false;
		}

		for marker in ENV_MARKERS {
			if path.join(marker).exists() {
				tracing::trace!("has marker ({marker}) -> true");
				return true;
			}
		}

		tracing::trace!("has no markers (spec.json or main.jsonnet) -> false");
		false
	}
}

impl Iterator for Candidates {
	/// Filesystem failures are reported rather than mistaken for an empty tree.
	type Item = Result<Candidate, std::io::Error>;

	fn next(&mut self) -> Option<Self::Item> {
		loop {
			let span = self.span.clone();
			let _guard = span.enter();

			if let Some(directory) = &mut self.directory {
				let entry = match directory.next() {
					Some(Ok(entry)) => entry,
					// Tanka never follows these links, so they must not hide valid environments.
					Some(Err(error))
						if error.loop_ancestor().is_some()
							|| error.io_error().is_some_and(|error| {
								error.kind() == std::io::ErrorKind::NotFound
							}) && error.path().is_some_and(|path| path.is_symlink()) =>
					{
						continue;
					}
					Some(Err(error)) => return Some(Err(error.into())),
					None => {
						self.directory = None;
						continue;
					}
				};
				// Walking finds environments by their default entrypoint and no
				// other, as Tanka's `FindFiles` does: a custom one is reachable
				// only by naming it.
				if entry.file_type().is_dir()
					&& Self::is_environment(entry.path())
					&& let Some(candidate) = self.in_directory(entry.path().to_path_buf())
				{
					return Some(Ok(candidate));
				}
				continue;
			}

			let path = self.paths.next()?;
			tracing::trace!(path = ?path, "processing path");
			let absolute = if path.is_absolute() {
				path
			} else {
				let current_dir = match &self.current_dir {
					Some(current_dir) => current_dir,
					None => match env::current_dir() {
						Ok(current_dir) => self.current_dir.insert(current_dir),
						Err(error) => return Some(Err(error)),
					},
				};
				current_dir.join(path)
			};

			// A path naming a file names the entrypoint, whatever it is called.
			// Tanka reads the same thing out of it, in `jpath.Filename`, and
			// asks no further questions: an existing file is an environment.
			//
			// Walking is the exception. `FindFiles` hands a named file straight
			// back and the walk then keeps only what is called `main.jsonnet`,
			// so naming anything else recursively finds nothing at all.
			let metadata = match fs::metadata(&absolute) {
				Ok(metadata) => metadata,
				Err(error) => return Some(Err(error)),
			};
			if metadata.is_file() {
				let named_default = absolute
					.file_name()
					.is_some_and(|name| name == JPath::DEFAULT_ENTRYPOINT);
				if self.search == Search::Tree && !named_default {
					tracing::trace!(path = ?absolute, "walking keeps only the default entrypoint");
					continue;
				}

				let directory = absolute
					.parent()
					.map(Path::to_path_buf)
					.unwrap_or_else(|| absolute.clone());
				if let Some(candidate) = self.unseen(directory, absolute) {
					return Some(Ok(candidate));
				}
				continue;
			}

			// A path that is itself an environment is that environment, rather
			// than somewhere to look for others — unless the whole tree was
			// asked for, in which case it is both, and what it contains is
			// found by walking it like any other directory.
			if self.search == Search::Environment && Self::is_environment(&absolute) {
				if let Some(candidate) = self.in_directory(absolute) {
					return Some(Ok(candidate));
				}
				continue;
			}

			let filter: for<'a> fn(&'a walkdir::DirEntry) -> bool = |entry| {
				if !entry.file_type().is_dir() {
					return true;
				}
				entry
					.file_name()
					.to_str()
					.is_none_or(|name| !SKIP_DIRS.contains(&name) && !name.starts_with('.'))
			};
			self.directory = Some(
				WalkDir::new(absolute)
					.follow_links(true)
					.into_iter()
					.filter_entry(filter),
			);
		}
	}
}

impl Engine {
	/// Environments under `paths`, one at a time.
	///
	/// Reading what a directory declares means evaluating Jsonnet, and this does
	/// it as it goes, so that a caller which stops early has not paid for the
	/// rest. Exporting wants that: it evaluates one environment while discovering
	/// the next.
	#[tracing::instrument]
	pub fn discover(&self, paths: Vec<PathBuf>, search: Search) -> Discover {
		Discover::new(self.clone(), paths, search)
	}

	/// Every environment under `paths`, reading several directories at once.
	///
	/// For callers that want all of them anyway, which listing and diffing do.
	/// The environments come back in the order [`Engine::discover`] would have
	/// handed them out, and so does the first failure among them.
	#[tracing::instrument]
	pub fn discover_all(&self, paths: Vec<PathBuf>) -> Result<Vec<Discovered>, Error> {
		let pool = rayon::ThreadPoolBuilder::new()
			.num_threads(available_parallelism())
			// Jsonnet evaluation recurses deeply.
			.stack_size(8 * 1024 * 1024)
			.build()
			.expect("a rayon pool can be built");

		// Failures are carried as text: a Jsonnet error's stack trace is `Rc`-based,
		// so it cannot leave the thread that raised it.
		let mut resolved: Vec<(usize, Result<Vec<Discovered>, String>)> = pool.install(|| {
			// Listing and diffing want everything below the paths they were
			// given, as tk's `FindEnvs` does.
			Candidates::new(paths, Search::Tree)
				.enumerate()
				.par_bridge()
				.map(|(index, candidate)| {
					let found = candidate
						.map_err(Error::from)
						.and_then(|candidate| self.resolve_candidate(candidate))
						.map_err(|error| error.to_string());
					(index, found)
				})
				.collect()
		});

		// Directories are resolved in whatever order the pool gets to them, which
		// should show up neither in the order environments come back nor in which of
		// several failures is reported.
		resolved.sort_by_key(|(index, _)| *index);

		let mut environments = Vec::new();
		for (_, found) in resolved {
			environments.extend(found.map_err(Error::Rendered)?);
		}

		Ok(environments)
	}

	/// Every environment a candidate declares.
	pub(crate) fn resolve_candidate(&self, candidate: Candidate) -> Result<Vec<Discovered>, Error> {
		// A `spec.json` beside the entrypoint is what makes an environment
		// static, exactly as tk's `DetectLoader` decides it.
		if candidate.directory.join("spec.json").exists() {
			return Ok(vec![Discovered::from_static(candidate)?]);
		}

		self.resolve_inline(candidate)
	}

	/// Every environment declared anywhere in an entrypoint.
	#[tracing::instrument(skip(self))]
	fn resolve_inline(&self, candidate: Candidate) -> Result<Vec<Discovered>, Error> {
		let jpath = JPath::resolve(candidate.entrypoint.as_ref())?;
		// The project's own configuration applies here too, or discovery would
		// evaluate an entrypoint differently than exporting it does.
		let options = self.jsonnet.options().for_project(&jpath)?;

		// Inline environments are named by the Jsonnet that declares them, but
		// their namespace still comes from where the entrypoint lives.
		let namespace = namespace_of(&jpath);

		// Deliberately not evaluated as any environment in particular: the specs
		// that would say how to evaluate them are what this is reading, and an
		// entrypoint may need Tanka's native functions just to declare them. tk
		// discovers the same way, and applies what it finds only when exporting.
		let mut evaluator = self.jsonnet.create_evaluator();
		options.apply(&mut evaluator)?;
		evaluator.with_import_paths(jpath.import_paths.clone())?;
		// Bound here exactly as when loading, as tk's `Peek` and `List` reach
		// the same `InlineLoader.Eval` its `Load` does.
		OwnSpec::Inline.bind::<Error>(&mut evaluator)?;
		let evaluation = self.evaluate_entrypoint(evaluator, &jpath, METADATA_EVAL_SCRIPT)?;

		// Collected in one go, rather than yielded from an iterator that borrows the
		// evaluation: evaluated values are `Rc`-based, so holding one would pin
		// discovery — and everything reading it — to this thread. What comes out is
		// owned, which is what lets one thread discover an environment and another
		// export it. The metadata script has already pruned every environment's
		// data, so this is small.
		let mut collector = InlineCollector::new(&candidate, namespace.as_deref());
		let standalone = collector.collect(evaluation.into_value())?;
		Ok(collector.finish(standalone))
	}
}

/// Environments under a set of paths, one at a time.
pub struct Discover {
	engine: Engine,
	candidates: Candidates,
	/// Environments from a directory that declares several, waiting to be handed
	/// out one at a time.
	found: VecDeque<Discovered>,
}

impl Discover {
	pub(crate) fn new(engine: Engine, paths: Vec<PathBuf>, search: Search) -> Discover {
		Discover {
			engine,
			candidates: Candidates::new(paths, search),
			found: VecDeque::new(),
		}
	}
}

impl Iterator for Discover {
	type Item = Result<Discovered, Error>;

	fn next(&mut self) -> Option<Self::Item> {
		loop {
			if let Some(discovered) = self.found.pop_front() {
				return Some(Ok(discovered));
			}

			match self.candidates.next()? {
				Ok(path) => match self.engine.resolve_candidate(path) {
					Ok(found) => self.found.extend(found),
					Err(error) => return Some(Err(error)),
				},
				Err(error) => return Some(Err(error.into())),
			}
		}
	}
}

fn available_parallelism() -> usize {
	std::thread::available_parallelism().map_or(1, std::num::NonZero::get)
}

/// The state shared while recursively collecting inline environments.
struct InlineCollector<'a> {
	candidate: &'a Candidate,
	namespace: Option<&'a str>,
	found: Vec<Discovered>,
}

impl<'a> InlineCollector<'a> {
	fn new(candidate: &'a Candidate, namespace: Option<&'a str>) -> InlineCollector<'a> {
		InlineCollector {
			candidate,
			namespace,
			found: Vec::new(),
		}
	}

	/// Collect every environment declared anywhere in `value`, depth first.
	///
	/// Returns whether `value` was itself an environment, rather than something
	/// with environments somewhere inside it.
	fn collect(&mut self, value: EvaluationValue) -> Result<bool, Error> {
		let deserializable = value.clone();
		match value.into_object() {
			Ok(object) => {
				// The metadata script leaves nothing but environments behind, but
				// checking the kind is cheap and keeps a stray object from being
				// deserialized as one.
				if object.has("apiVersion", Hidden::Skip)?
					&& object
						.get("kind", Hidden::Skip)?
						.and_then(|kind| kind.as_str())
						.as_deref()
						== Some("Environment")
				{
					let environment: Environment<'static> = deserializable.deserialize()?;
					self.found.push(Discovered::from_environment(
						self.candidate,
						self.namespace,
						environment,
					));
					return Ok(true);
				}

				for value in object.into_values() {
					self.collect(value?)?;
				}
			}
			Err(value) => {
				if let Ok(array) = value.into_array() {
					for value in array.into_values() {
						self.collect(value?)?;
					}
				}
			}
		}

		Ok(false)
	}

	fn finish(mut self, standalone: bool) -> Vec<Discovered> {
		if standalone {
			for discovered in &mut self.found {
				discovered.standalone = true;
			}
		}
		self.found
	}
}

impl Discovered {
	pub(crate) fn from_static(candidate: Candidate) -> Result<Self, Error> {
		let spec_path = candidate.directory.join("spec.json");
		let jpath = JPath::resolve(candidate.entrypoint.as_ref()).ok();
		let content = fs::read_to_string(&spec_path)?;
		let environment = serde_json::from_str::<Environment<'_>>(&content)?;
		let mut environment = environment.without_data();

		// A static environment is named after its directory and carries its
		// entrypoint as its namespace, whatever `spec.json` says. Best effort: an
		// environment whose entrypoint cannot be resolved fails later, when it is
		// evaluated, with a better error than discovery could give.
		if let Some(jpath) = jpath {
			crate::metadata::apply_paths(&mut environment.metadata, &jpath, true);
		}

		Ok(Self {
			path: candidate.directory,
			entrypoint: candidate.entrypoint,
			is_static: true,
			standalone: true,
			environment,
		})
	}

	fn from_environment(
		candidate: &Candidate,
		namespace: Option<&str>,
		environment: Environment<'_>,
	) -> Self {
		let mut environment = environment.without_data();
		if let Some(namespace) = namespace {
			environment.metadata.namespace = Some(namespace.to_owned());
		}

		Self {
			path: Arc::clone(&candidate.directory),
			entrypoint: Arc::clone(&candidate.entrypoint),
			is_static: false,
			standalone: false,
			environment,
		}
	}
}

/// An environment's `metadata.namespace`: its entrypoint, relative to the
/// project root. See [`crate::metadata::apply_paths`].
fn namespace_of(jpath: &JPath) -> Option<Arc<str>> {
	jpath
		.entrypoint
		.strip_prefix(&jpath.root_directory)
		.ok()
		.map(|relative| relative.to_string_lossy().as_ref().into())
}

#[cfg(test)]
mod tests {
	use std::fs;
	use std::sync::atomic::{AtomicUsize, Ordering};

	use super::*;

	static NEXT_TEMP_DIR: AtomicUsize = AtomicUsize::new(0);

	struct TempDir(PathBuf);

	impl TempDir {
		fn new() -> std::io::Result<Self> {
			let path = env::temp_dir().join(format!(
				"rtk-environments-{}-{}",
				std::process::id(),
				NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
			));
			fs::create_dir(&path)?;
			Ok(Self(path))
		}

		fn path(&self) -> &Path {
			&self.0
		}
	}

	impl Drop for TempDir {
		fn drop(&mut self) {
			let _ = fs::remove_dir_all(&self.0);
		}
	}

	fn test_engine() -> Engine {
		Engine::new(rtk_jsonnet::Engine::new(rtk_jsonnet::Options::default()))
	}

	/// An environment declared in Jsonnet, optionally alongside another.
	fn inline(root: &Path, alongside: bool) {
		fs::create_dir_all(root.join("env")).unwrap();
		// Resolving an entrypoint's import paths needs a project to resolve within.
		fs::write(root.join("jsonnetfile.json"), "{}").unwrap();

		let declare = |name: &str| {
			format!(
				r"{{
					apiVersion: 'tanka.dev/v1alpha1',
					kind: 'Environment',
					metadata: {{ name: '{name}' }},
					spec: {{ namespace: '{name}' }},
					data: {{}},
				}}"
			)
		};

		let main = if alongside {
			format!(
				"{{ first: {}, second: {} }}",
				declare("first"),
				declare("second")
			)
		} else {
			declare("only")
		};

		fs::write(root.join("env/main.jsonnet"), main).unwrap();
	}

	/// A project with every shape discovery has to walk: static environments, a
	/// file declaring several inline ones, an environment nested below another
	/// directory, and a directory that is not an environment at all.
	fn mixed_project(root: &Path) {
		fs::write(root.join("jsonnetfile.json"), "{}").unwrap();

		for name in ["alpha", "beta"] {
			fs::create_dir_all(root.join(name)).unwrap();
			fs::write(root.join(name).join("main.jsonnet"), "{}").unwrap();
			fs::write(
				root.join(name).join("spec.json"),
				format!(
					r#"{{"apiVersion":"tanka.dev/v1alpha1","kind":"Environment","metadata":{{"name":"{name}"}},"spec":{{}}}}"#
				),
			)
			.unwrap();
		}

		fs::create_dir_all(root.join("several")).unwrap();
		let declare = |name: &str| {
			format!(
				r"{{
					apiVersion: 'tanka.dev/v1alpha1',
					kind: 'Environment',
					metadata: {{ name: '{name}' }},
					spec: {{ namespace: '{name}' }},
					data: {{}},
				}}"
			)
		};
		fs::write(
			root.join("several/main.jsonnet"),
			format!(
				"{{ a: {}, b: {}, c: {} }}",
				declare("one"),
				declare("two"),
				declare("three")
			),
		)
		.unwrap();

		fs::create_dir_all(root.join("nested/deeper/env")).unwrap();
		fs::write(root.join("nested/deeper/env/main.jsonnet"), "{}").unwrap();
		fs::write(
			root.join("nested/deeper/env/spec.json"),
			r#"{"apiVersion":"tanka.dev/v1alpha1","kind":"Environment","metadata":{"name":"nested"},"spec":{}}"#,
		)
		.unwrap();

		fs::create_dir_all(root.join("not-an-environment")).unwrap();
		fs::write(root.join("not-an-environment/readme.txt"), "nothing here").unwrap();
	}

	fn described(environments: &[Discovered]) -> Vec<(PathBuf, Option<String>, bool, bool)> {
		environments
			.iter()
			.map(|found| {
				(
					found.path.as_ref().clone(),
					found.environment.metadata.name.clone(),
					found.is_static,
					found.standalone,
				)
			})
			.collect()
	}

	#[test]
	fn discovering_all_at_once_finds_what_discovering_one_at_a_time_does() {
		let temp = TempDir::new().unwrap();
		mixed_project(temp.path());
		// Named twice, and once as a file rather than its directory, so that
		// skipping a directory already seen is exercised.
		let paths = vec![
			temp.path().to_path_buf(),
			temp.path().join("alpha"),
			temp.path().join("several/main.jsonnet"),
		];

		let one_at_a_time = Discover::new(test_engine(), paths.clone(), Search::Tree)
			.collect::<Result<Vec<_>, _>>()
			.unwrap();
		let all_at_once = test_engine().discover_all(paths).unwrap();

		assert!(one_at_a_time.len() >= 6, "{:?}", described(&one_at_a_time));
		assert_eq!(described(&all_at_once), described(&one_at_a_time));
	}

	#[test]
	fn discovering_all_at_once_reports_the_failure_discovering_one_at_a_time_would() {
		let temp = TempDir::new().unwrap();
		let root = temp.path();
		fs::write(root.join("jsonnetfile.json"), "{}").unwrap();

		// Several environments that cannot be read, so that which failure is
		// reported is a choice rather than a foregone conclusion.
		for name in ["a-broken", "b-broken", "c-broken"] {
			fs::create_dir_all(root.join(name)).unwrap();
			fs::write(
				root.join(name).join("main.jsonnet"),
				format!("error '{name} is broken'"),
			)
			.unwrap();
		}
		fs::create_dir_all(root.join("d-fine")).unwrap();
		fs::write(root.join("d-fine/main.jsonnet"), "{}").unwrap();

		let paths = vec![root.to_path_buf()];
		let expected = Discover::new(test_engine(), paths.clone(), Search::Tree)
			.collect::<Result<Vec<_>, _>>()
			.expect_err("the broken environments fail")
			.to_string();

		// Run it more than once: the answer should not depend on which thread
		// finished first.
		for _ in 0..8 {
			let error = test_engine()
				.discover_all(paths.clone())
				.expect_err("the broken environments fail");
			assert_eq!(error.to_string(), expected);
		}
	}

	#[test]
	fn only_an_environment_declared_alongside_others_has_to_be_selected() {
		// An entrypoint that evaluates to one environment can simply be
		// evaluated. Picking one out of several has to happen inside Jsonnet, by
		// name, which is worth avoiding when there is nothing to pick from: an
		// entrypoint taking top level arguments has to be called, and calling it
		// is what evaluating it plainly does.
		let temp = TempDir::new().unwrap();
		inline(temp.path(), false);
		let environments =
			Discover::new(test_engine(), vec![temp.path().join("env")], Search::Tree)
				.collect::<Result<Vec<_>, _>>()
				.unwrap();

		assert_eq!(environments.len(), 1);
		assert!(environments[0].standalone);
		assert_eq!(environments[0].selected_by(), None);
		assert_eq!(
			environments[0].environment.metadata.name.as_deref(),
			Some("only"),
			"the environment still knows its own name"
		);

		let temp = TempDir::new().unwrap();
		inline(temp.path(), true);
		let mut environments =
			Discover::new(test_engine(), vec![temp.path().join("env")], Search::Tree)
				.collect::<Result<Vec<_>, _>>()
				.unwrap();
		environments.sort_by(|a, b| {
			a.environment
				.metadata
				.name
				.cmp(&b.environment.metadata.name)
		});

		assert_eq!(environments.len(), 2);
		assert!(environments.iter().all(|found| !found.standalone));
		assert_eq!(environments[0].selected_by(), Some("first"));
		assert_eq!(environments[1].selected_by(), Some("second"));
	}

	#[test]
	fn a_static_environment_is_never_selected_by_name() {
		let temp = TempDir::new().unwrap();
		let root = temp.path();
		fs::create_dir_all(root.join("env")).unwrap();
		fs::write(root.join("env/main.jsonnet"), "{}").unwrap();
		fs::write(
			root.join("env/spec.json"),
			r#"{"apiVersion":"tanka.dev/v1alpha1","kind":"Environment","metadata":{"name":"env"},"spec":{}}"#,
		)
		.unwrap();

		let environments = Discover::new(test_engine(), vec![root.join("env")], Search::Tree)
			.collect::<Result<Vec<_>, _>>()
			.unwrap();

		assert_eq!(environments.len(), 1);
		assert_eq!(environments[0].selected_by(), None);
	}

	#[test]
	fn finds_static_environment_metadata() {
		let temp = TempDir::new().unwrap();
		let root = temp.path();
		fs::create_dir_all(root.join("env")).unwrap();
		fs::write(root.join("env/main.jsonnet"), "{}").unwrap();
		fs::write(
			root.join("env/spec.json"),
			r#"{"apiVersion":"tanka.dev/v1alpha1","kind":"Environment","metadata":{"name":"env","labels":{"tier":"test"}},"spec":{"namespace":"default","exportJsonnetImplementation":"jrsonnet"}}"#,
		)
		.unwrap();

		let environments = Discover::new(test_engine(), vec![root.join("env")], Search::Tree)
			.collect::<Result<Vec<_>, _>>()
			.unwrap();
		assert_eq!(environments.len(), 1);
		assert!(environments[0].is_static);
		assert_eq!(
			environments[0].environment.metadata.name.as_deref(),
			Some("env")
		);
		assert_eq!(
			environments[0]
				.environment
				.spec
				.export_jsonnet_implementation
				.as_ref()
				.map(rtk_spec::canonical::JsonentImplementationOrConfig::implementation),
			Some(&rtk_spec::canonical::JsonnetImplementation::Jrsonnet)
		);
		assert_eq!(
			environments[0]
				.environment
				.metadata
				.labels
				.as_ref()
				.and_then(|labels| labels.get("tier"))
				.map(AsRef::as_ref),
			Some("test")
		);
	}

	#[test]
	fn finds_inline_environments_without_manifesting() {
		let temp = TempDir::new().unwrap();
		let root = temp.path();
		fs::write(root.join("jsonnetfile.json"), "{}").unwrap();
		fs::create_dir_all(root.join("env")).unwrap();
		fs::write(
			root.join("env/main.jsonnet"),
			r"{
				dev: { apiVersion: 'tanka.dev/v1alpha1', kind: 'Environment', metadata: { name: 'dev', labels: { tier: 'test' } }, spec: { namespace: 'default' } },
				prod: { apiVersion: 'tanka.dev/v1alpha1', kind: 'Environment', metadata: { name: 'prod' }, spec: { namespace: 'default', exportJsonnetImplementation: 'jrsonnet' } },
			}",
		)
		.unwrap();

		let environments = Discover::new(test_engine(), vec![root.join("env")], Search::Tree)
			.collect::<Result<Vec<_>, _>>()
			.unwrap();
		assert_eq!(environments.len(), 2);
		assert!(
			environments
				.iter()
				.all(|environment| !environment.is_static)
		);
		assert!(
			environments
				.iter()
				.any(|environment| environment.environment.metadata.name.as_deref() == Some("dev"))
		);
		assert!(
			environments.iter().any(
				|environment| environment.environment.metadata.name.as_deref() == Some("prod")
			)
		);
	}

	#[test]
	fn skips_directories_and_suppresses_duplicates() {
		let temp = TempDir::new().unwrap();
		let root = temp.path();
		for directory in ["env", "vendor/ignored", "target/helm/ignored"] {
			fs::create_dir_all(root.join(directory)).unwrap();
			fs::write(root.join(directory).join("main.jsonnet"), "{}").unwrap();
			fs::write(
				root.join(directory).join("spec.json"),
				r#"{"apiVersion":"tanka.dev/v1alpha1","kind":"Environment","metadata":{},"spec":{}}"#,
			)
			.unwrap();
		}

		let environments = Discover::new(
			test_engine(),
			vec![root.to_path_buf(), root.join("env")],
			Search::Tree,
		)
		.collect::<Result<Vec<_>, _>>()
		.unwrap();
		assert_eq!(environments.len(), 1);
		assert_eq!(environments[0].path.as_path(), root.join("env"));
	}

	/// An environment's namespace is its entrypoint relative to its project root,
	/// so it says the same thing however discovery was pointed at it.
	fn namespaces(path: PathBuf) -> Vec<String> {
		let mut namespaces = test_engine()
			.discover_all(vec![path])
			.unwrap()
			.into_iter()
			.filter_map(|discovered| discovered.environment.metadata.namespace)
			.collect::<Vec<_>>();
		namespaces.sort();
		namespaces
	}

	/// A project holding one inline entrypoint that declares two environments.
	fn inline_project(root: &Path) -> PathBuf {
		let project = root.join("project");
		fs::create_dir_all(&project).unwrap();
		inline(&project, true);
		project
	}

	/// A project holding one static environment.
	fn static_project(root: &Path) -> PathBuf {
		let project = root.join("project");
		let environment = project.join("environments/dev");
		fs::create_dir_all(&environment).unwrap();
		fs::write(project.join("jsonnetfile.json"), "{}").unwrap();
		fs::write(environment.join("main.jsonnet"), "{}").unwrap();
		fs::write(
			environment.join("spec.json"),
			r#"{"apiVersion":"tanka.dev/v1alpha1","kind":"Environment","metadata":{},"spec":{"namespace":"default"}}"#,
		)
		.unwrap();
		project
	}

	#[test]
	fn an_inline_environments_namespace_does_not_depend_on_where_it_was_found() {
		let temp = TempDir::new().unwrap();
		let project = inline_project(temp.path());
		let expected = vec!["env/main.jsonnet".to_owned(), "env/main.jsonnet".to_owned()];

		assert_eq!(
			namespaces(project.clone()),
			expected,
			"from the project root"
		);
		assert_eq!(
			namespaces(temp.path().to_path_buf()),
			expected,
			"from the directory above it"
		);
		assert_eq!(namespaces(project.join("env")), expected, "from inside it");
		assert_eq!(
			namespaces(project.join("env/main.jsonnet")),
			expected,
			"from the entrypoint itself"
		);
	}

	#[test]
	fn a_static_environments_namespace_does_not_depend_on_where_it_was_found() {
		let temp = TempDir::new().unwrap();
		let project = static_project(temp.path());
		let expected = vec!["environments/dev/main.jsonnet".to_owned()];

		assert_eq!(
			namespaces(project.clone()),
			expected,
			"from the project root"
		);
		assert_eq!(
			namespaces(temp.path().to_path_buf()),
			expected,
			"from the directory above it"
		);
		assert_eq!(
			namespaces(project.join("environments")),
			expected,
			"from between the two"
		);
		assert_eq!(
			namespaces(project.join("environments/dev")),
			expected,
			"from the environment itself"
		);
	}

	/// A project root that is an environment in its own right must not hide the
	/// environments below it. tk's `FindFiles` walks the whole tree and collects
	/// every entrypoint; the "stop at a valid environment" behaviour it once had
	/// was removed in v0.27.0.
	#[test]
	fn a_root_that_is_itself_an_environment_does_not_hide_the_rest() {
		let temp = TempDir::new().unwrap();
		let root = temp.path();
		fs::write(root.join("jsonnetfile.json"), "{}").unwrap();
		// The root is an entrypoint of its own, declaring no environments.
		fs::write(root.join("main.jsonnet"), "{}").unwrap();
		for name in ["alpha", "beta"] {
			fs::create_dir_all(root.join(name)).unwrap();
			fs::write(root.join(name).join("main.jsonnet"), "{}").unwrap();
			fs::write(
				root.join(name).join("spec.json"),
				r#"{"apiVersion":"tanka.dev/v1alpha1","kind":"Environment","metadata":{},"spec":{}}"#,
			)
			.unwrap();
		}

		let mut names = test_engine()
			.discover_all(vec![root.to_path_buf()])
			.unwrap()
			.into_iter()
			.filter_map(|discovered| discovered.environment.metadata.name)
			.collect::<Vec<_>>();
		names.sort();

		assert_eq!(names, vec!["alpha".to_owned(), "beta".to_owned()]);
	}

	/// A directory holding two entrypoints is two environments, told apart by
	/// which one was named — and walking only ever finds the default.
	#[test]
	fn an_entrypoint_of_another_name_is_found_only_by_naming_it() {
		let temp = TempDir::new().unwrap();
		let root = temp.path();
		let environment = root.join("env");
		fs::create_dir_all(&environment).unwrap();
		fs::write(root.join("jsonnetfile.json"), "{}").unwrap();
		fs::write(environment.join("main.jsonnet"), "{}").unwrap();
		fs::write(environment.join("custom.jsonnet"), "{}").unwrap();
		fs::write(
			environment.join("spec.json"),
			r#"{"apiVersion":"tanka.dev/v1alpha1","kind":"Environment","metadata":{},"spec":{}}"#,
		)
		.unwrap();

		let entrypoints = |paths: Vec<PathBuf>, search| {
			let mut found = Discover::new(test_engine(), paths, search)
				.collect::<Result<Vec<_>, _>>()
				.unwrap()
				.into_iter()
				.map(|discovered| discovered.entrypoint.as_ref().clone())
				.collect::<Vec<_>>();
			found.sort();
			found
		};

		assert_eq!(
			entrypoints(
				vec![environment.join("custom.jsonnet")],
				Search::Environment
			),
			[environment.join("custom.jsonnet")],
			"naming an entrypoint selects it"
		);
		assert_eq!(
			entrypoints(vec![environment.clone()], Search::Environment),
			[environment.join("main.jsonnet")],
			"naming the directory takes the default entrypoint"
		);
		assert_eq!(
			entrypoints(vec![root.to_path_buf()], Search::Tree),
			[environment.join("main.jsonnet")],
			"walking finds the default entrypoint and no other"
		);
		assert_eq!(
			entrypoints(vec![environment.join("custom.jsonnet")], Search::Tree),
			Vec::<PathBuf>::new(),
			"walking keeps only the default entrypoint, even when named"
		);

		// Two entrypoints in one directory are two environments; the same
		// entrypoint reached twice is one.
		assert_eq!(
			entrypoints(
				vec![environment.clone(), environment.join("custom.jsonnet")],
				Search::Environment
			),
			[
				environment.join("custom.jsonnet"),
				environment.join("main.jsonnet")
			]
		);
		assert_eq!(
			entrypoints(
				vec![environment.clone(), environment.join("main.jsonnet")],
				Search::Environment
			),
			[environment.join("main.jsonnet")]
		);
	}

	/// Asking for one environment still means that one, not everything below it.
	#[test]
	fn searching_for_one_environment_does_not_walk_into_it() {
		let temp = TempDir::new().unwrap();
		let root = temp.path();
		let outer = root.join("outer");
		let nested = outer.join("nested");
		fs::create_dir_all(&nested).unwrap();
		fs::write(root.join("jsonnetfile.json"), "{}").unwrap();
		for directory in [&outer, &nested] {
			fs::write(directory.join("main.jsonnet"), "{}").unwrap();
			fs::write(
				directory.join("spec.json"),
				r#"{"apiVersion":"tanka.dev/v1alpha1","kind":"Environment","metadata":{},"spec":{}}"#,
			)
			.unwrap();
		}

		let found = Discover::new(test_engine(), vec![outer.clone()], Search::Environment)
			.collect::<Result<Vec<_>, _>>()
			.unwrap();
		assert_eq!(found.len(), 1);
		assert_eq!(found[0].path.as_path(), outer);

		let walked = Discover::new(test_engine(), vec![outer], Search::Tree)
			.collect::<Result<Vec<_>, _>>()
			.unwrap();
		assert_eq!(walked.len(), 2);
	}

	/// An environment that vendors for itself is its own project, so its
	/// namespace is relative to *it*, and it is named `.` for having nothing
	/// left over. Verified against tk, which reports exactly this.
	#[test]
	fn an_environment_that_vendors_for_itself_is_its_own_root() {
		let temp = TempDir::new().unwrap();
		let root = temp.path();
		let environment = root.join("project/environments/ge-logs/dev.ge-logs");
		fs::create_dir_all(&environment).unwrap();
		fs::write(root.join("project/jsonnetfile.json"), "{}").unwrap();
		fs::write(environment.join("main.jsonnet"), "{}").unwrap();
		fs::write(environment.join("jsonnetfile.json"), "{}").unwrap();
		fs::write(
			environment.join("spec.json"),
			r#"{"apiVersion":"tanka.dev/v1alpha1","kind":"Environment","metadata":{},"spec":{"namespace":"ge-logs"}}"#,
		)
		.unwrap();

		let discovered = test_engine()
			.discover_all(vec![root.join("project")])
			.unwrap();

		assert_eq!(discovered.len(), 1);
		assert_eq!(
			discovered[0].environment.metadata.namespace.as_deref(),
			Some("main.jsonnet")
		);
		assert_eq!(
			discovered[0].environment.metadata.name.as_deref(),
			Some(".")
		);
	}
	#[test]
	fn missing_paths_are_discovery_errors() {
		let directory = TempDir::new().unwrap();
		for search in [Search::Tree, Search::Environment] {
			let missing = directory.path().join("missing");
			let mut candidates = Candidates::new(vec![missing], search);
			let error = candidates
				.next()
				.unwrap()
				.err()
				.expect("missing path must fail");
			assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
			assert!(candidates.next().is_none());
		}
	}

	#[test]
	fn an_existing_empty_directory_is_not_an_error() {
		let directory = TempDir::new().unwrap();
		assert!(
			Candidates::new(vec![directory.path().to_owned()], Search::Tree)
				.next()
				.is_none()
		);
	}
	#[cfg(unix)]
	#[test]
	fn internal_broken_links_and_cycles_do_not_hide_environments() {
		use std::os::unix::fs::symlink;

		let directory = TempDir::new().unwrap();
		let root = directory.path();
		inline(root, false);
		fs::create_dir_all(root.join("env/venv/bin")).unwrap();
		symlink("missing-python", root.join("env/venv/bin/python")).unwrap();
		symlink("missing-directory", root.join("broken-directory")).unwrap();
		symlink(".", root.join("cycle")).unwrap();
		symlink("env", root.join("linked-env")).unwrap();

		let found = test_engine().discover_all(vec![root.to_owned()]).unwrap();
		assert_eq!(found.len(), 2);
		let paths: std::collections::HashSet<_> =
			found.iter().map(|found| found.path.as_path()).collect();
		assert!(paths.contains(root.join("env").as_path()));
		assert!(paths.contains(root.join("linked-env").as_path()));
	}

	#[cfg(unix)]
	#[test]
	fn an_explicit_broken_link_is_a_missing_path_error() {
		use std::os::unix::fs::symlink;

		let directory = TempDir::new().unwrap();
		let broken = directory.path().join("broken");
		symlink("missing", &broken).unwrap();
		for search in [Search::Tree, Search::Environment] {
			let error = Candidates::new(vec![broken.clone()], search)
				.next()
				.unwrap()
				.err()
				.unwrap();
			assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
		}
	}
}
