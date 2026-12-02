//! jsonnet interpreter implementation
#![cfg_attr(nightly, feature(thread_local))]
// Suppress warnings from jrsonnet-gcmodule's Trace derive macro on #[trace(skip)] fields
#![allow(unused_assignments)]

// For jrsonnet-macros
extern crate self as jrsonnet_evaluator;

mod arr;
pub mod async_import;
mod ctx;
mod dynamic;
pub mod error;
mod evaluate;
pub mod function;
pub mod gc;
mod import;
mod integrations;
pub mod manifest;
mod obj;
mod prepared_import;
pub mod stack;
pub mod stdlib;
pub mod tla;
pub mod trace;
pub mod typed;
pub mod val;

use std::{
	any::Any,
	cell::{RefCell, RefMut},
	clone::Clone,
	fmt::{self, Debug},
	marker::PhantomData,
	rc::Rc,
};

pub use ctx::*;
pub use dynamic::*;
pub use error::{Error, ErrorKind::*, Result, ResultExt, StackTraceElement};
pub use evaluate::ensure_sufficient_stack;
use function::CallLocation;
use hashbrown::hash_map::Entry;
pub use import::*;
use jrsonnet_gcmodule::{Cc, Trace, cc_dyn};
pub use jrsonnet_interner::{IBytes, IStr};
use jrsonnet_ir::Expr;
pub use jrsonnet_ir::{
	NumValue, Source, SourceDefaultIgnoreJpath, SourcePath, SourceUrl, SourceVirtual, Span,
};
#[doc(hidden)]
pub use jrsonnet_macros;
pub use prepared_import::PreparedImportCache;

#[cfg(not(any(feature = "ir-parser", feature = "peg-parser")))]
compile_error!("at least one of `ir-parser` or `peg-parser` features must be enabled");

pub use error::SyntaxError;
pub use obj::*;
pub use rustc_hash;
use stack::check_depth;
pub use tla::apply_tla;
pub use val::{Thunk, Val};

pub mod analyze;
use self::analyze::{LExpr, LocalId, analyze_root};
use crate::gc::EvalMap;

#[allow(clippy::needless_return)]
pub(crate) fn parse_jsonnet(code: &str, source: Source) -> Result<Expr, SyntaxError> {
	#[cfg(feature = "peg-parser")]
	{
		use std::sync::LazyLock;
		static USE_LEGACY_PARSER: LazyLock<bool> =
			LazyLock::new(|| std::env::var_os("JRSONNET_LEGACY_PARSER").is_some());

		if *USE_LEGACY_PARSER {
			return parse_peg(code, source);
		}
	}
	#[cfg(feature = "ir-parser")]
	{
		return parse_ir(code, source);
	}
	#[cfg(feature = "peg-parser")]
	{
		return parse_peg(code, source);
	}
}

#[cfg(feature = "ir-parser")]
fn parse_ir(code: &str, source: Source) -> Result<Expr, SyntaxError> {
	jrsonnet_ir_parser::parse(code, &jrsonnet_ir_parser::ParserSettings { source }).map_err(|e| {
		SyntaxError {
			message: e.message,
			location: e.location,
		}
	})
}

#[cfg(feature = "peg-parser")]
fn parse_peg(code: &str, source: Source) -> Result<Expr, SyntaxError> {
	jrsonnet_peg_parser::parse(code, &jrsonnet_peg_parser::ParserSettings { source }).map_err(|e| {
		let message = e
			.expected
			.tokens()
			.find(|t| t.starts_with("!!!"))
			.map_or_else(
				|| {
					format!(
						"expected {}, got {:?}",
						e.expected,
						code.chars()
							.nth(e.location.0)
							.map_or_else(|| "EOF".into(), |c: char| c.to_string())
					)
				},
				|v| v[3..].into(),
			);
		SyntaxError {
			message,
			location: e.location,
		}
	})
}

cc_dyn!(
	#[derive(Clone)]
	CcUnbound<V>,
	Unbound<Bound = V>
);

/// Thunk without bound `super`/`this`
/// object inheritance may be overriden multiple times, and will be fixed only on field read
pub trait Unbound: Trace {
	/// Type of value after object context is bound
	type Bound;
	/// Create value bound to specified object context
	fn bind(&self, sup_this: SupThis) -> Result<Self::Bound>;
}

/// Object fields may, or may not depend on `this`/`super`, this enum allows cheaper reuse of object-independent fields for native code
/// Standard jsonnet fields are always unbound
#[derive(Clone, Trace)]
pub enum MaybeUnbound {
	/// Value needs to be bound to `this`/`super`
	Unbound(CcUnbound<Val>),
	/// Value is object-independent
	Bound(Thunk<Val>),
	Const(Val),
}

impl Debug for MaybeUnbound {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "MaybeUnbound")
	}
}
impl MaybeUnbound {
	/// Attach object context to value, if required
	pub fn evaluate(&self, sup_this: SupThis) -> Result<Val> {
		match self {
			Self::Unbound(v) => v.0.bind(sup_this),
			Self::Bound(v) => Ok(v.evaluate()?),
			Self::Const(v) => Ok(v.clone()),
		}
	}
}

cc_dyn!(CcContextInitializer, ContextInitializer);

/// During import, this trait will be called to create initial context for file.
/// It may initialize global variables, stdlib for example.
pub trait ContextInitializer {
	/// For composability: extend builder. May panic if this initialization is not supported,
	/// and the context may only be created via `initialize`.
	fn populate(&self, for_file: Source, builder: &mut InitialContextBuilder);
	/// Allows upcasting from abstract to concrete context initializer.
	/// jrsonnet by itself doesn't use this method, it is allowed for it to panic.
	fn as_any(&self) -> &dyn Any;
}
impl<T> ContextInitializer for &T
where
	T: ContextInitializer,
{
	fn populate(&self, for_file: Source, builder: &mut InitialContextBuilder) {
		(*self).populate(for_file, builder);
	}

	fn as_any(&self) -> &dyn Any {
		(*self).as_any()
	}
}

/// Context initializer which adds nothing.
impl ContextInitializer for () {
	fn populate(&self, _for_file: Source, _builder: &mut InitialContextBuilder) {}
	fn as_any(&self) -> &dyn Any {
		self
	}
}

impl<T> ContextInitializer for Option<T>
where
	T: ContextInitializer + 'static,
{
	fn populate(&self, for_file: Source, builder: &mut InitialContextBuilder) {
		if let Some(ctx) = self {
			ctx.populate(for_file, builder);
		}
	}

	fn as_any(&self) -> &dyn Any {
		self
	}
}

macro_rules! impl_context_initializer {
	($($gen:ident)*) => {
		#[allow(non_snake_case)]
		impl<$($gen: ContextInitializer + Trace,)*> ContextInitializer for ($($gen,)*) {
			fn populate(&self, for_file: Source, builder: &mut InitialContextBuilder) {
				let ($($gen,)*) = self;
				$($gen.populate(for_file.clone(), builder);)*
			}
			fn as_any(&self) -> &dyn Any {
				self
			}
		}
	};
	($($cur:ident)* @ $c:ident $($rest:ident)*) => {
		impl_context_initializer!($($cur)*);
		impl_context_initializer!($($cur)* $c @ $($rest)*);
	};
	($($cur:ident)* @) => {
		impl_context_initializer!($($cur)*);
	}
}
impl_context_initializer! {
	A @ B C D E F G
}

/// How an evaluated import result is cached.
#[derive(Trace)]
enum CachedEvaluation {
	/// Object results are stored as weak references. The value stays alive
	/// only while callers hold their own [`ObjValue`] references. When all
	/// callers drop, the weak expires and a re-import will re-evaluate.
	WeakObj(WeakObjValue),
	/// Non-object results (strings, numbers, arrays, etc.) are small and
	/// stored as strong references.
	Other(Val),
}

#[derive(Clone, Trace)]
struct PreparedImport {
	externals: Vec<(IStr, LocalId)>,
	lir: Rc<LExpr>,
}

#[derive(Trace)]
struct FileData {
	string: Option<IStr>,
	bytes: Option<IBytes>,
	parsed: Option<Rc<Expr>>,
	prepared: Option<PreparedImport>,
	evaluated: Option<CachedEvaluation>,

	evaluating: bool,
}
impl FileData {
	fn new_string(data: IStr) -> Self {
		Self {
			string: Some(data),
			bytes: None,
			parsed: None,
			prepared: None,
			evaluated: None,
			evaluating: false,
		}
	}
	fn new_bytes(data: IBytes) -> Self {
		Self {
			string: None,
			bytes: Some(data),
			parsed: None,
			prepared: None,
			evaluated: None,
			evaluating: false,
		}
	}
	pub(crate) fn get_string(&mut self) -> Option<IStr> {
		if self.string.is_none() {
			self.string = Some(
				self.bytes
					.as_ref()
					.expect("either string or bytes should be set")
					.clone()
					.cast_str()?,
			);
		}
		Some(self.string.clone().expect("just set"))
	}
}

#[derive(Trace)]
pub struct EvaluationStateInternals {
	// Manages raw storage, not the values in it. Each arena-backed payload retains its own handle.
	#[cfg(feature = "scoped-arena")]
	#[trace(skip)]
	lazy_allocator: Option<rtk_arena_allocator::SharedArenaAlloc>,
	/// Internal state
	file_cache: RefCell<EvalMap<SourcePath, FileData>>,
	prepared_import_cache: Option<PreparedImportCache>,
	/// Context initializer, which will be used for imports and everything
	/// [`NoopContextInitializer`] is used by default, most likely you want to have `jrsonnet-stdlib`
	context_initializer: CcContextInitializer,
	/// Used to resolve file locations/contents
	import_resolver: Rc<dyn ImportResolver>,
}

impl EvaluationStateInternals {
	// State-owned tables may be created before enter(), or while another state is active.
	fn empty_map<K, V>(
		#[cfg(feature = "scoped-arena")] allocator: Option<rtk_arena_allocator::SharedArenaAlloc>,
	) -> EvalMap<K, V> {
		#[cfg(feature = "scoped-arena")]
		return EvalMap::new_in(gc::payload::PayloadAlloc(allocator));
		#[cfg(not(feature = "scoped-arena"))]
		EvalMap::default()
	}
}

/// Maintains stack trace and import resolution
#[derive(Clone, Trace)]
pub struct State(Cc<EvaluationStateInternals>);

thread_local! {
	pub static DEFAULT_STATE: State = State::builder().build_inner(false);
	pub static STATE: RefCell<Option<State>> = const {RefCell::new(None)};
}
pub struct StateEnterGuard(PhantomData<()>);
impl Drop for StateEnterGuard {
	fn drop(&mut self) {
		STATE.with_borrow_mut(|v| *v = None);
	}
}

#[cfg(feature = "scoped-arena")]
fn with_lazy_allocator<R>(
	f: impl FnOnce(Option<&rtk_arena_allocator::SharedArenaAlloc>) -> R,
) -> R {
	// TLS selects storage only at construction. Releasing a box never consults TLS.
	// Release the slot borrow before constructing user-defined thunks or GC nodes.
	let alloc = STATE
		.try_with(|s| s.try_borrow().ok()?.as_ref()?.0.lazy_allocator.clone())
		.ok()
		.flatten();
	f(alloc.as_ref())
}

pub fn with_state<V>(v: impl FnOnce(State) -> V) -> V {
	if let Some(state) = STATE.with_borrow(Clone::clone) {
		v(state)
	} else {
		let s = DEFAULT_STATE.with(Clone::clone);
		v(s)
	}
}

#[cfg(feature = "scoped-arena")]
pub use rtk_arena_allocator::ArenaProbe;

impl State {
	/// Observe whether the evaluation arena has initialized its heap without keeping the arena alive.
	#[cfg(feature = "scoped-arena")]
	pub fn arena_probe(&self) -> Option<ArenaProbe> {
		self.0.lazy_allocator.as_ref().map(|alloc| alloc.probe())
	}

	/// Enter this state, borrowing the existing scope on same-state re-entry.
	/// Panics if a different state is active on this thread.
	pub fn enter_or_reuse(&self) -> Option<StateEnterGuard> {
		STATE.with_borrow_mut(|active| {
			if let Some(active) = active {
				assert!(
					Cc::ptr_eq(&self.0, &active.0),
					"a different jrsonnet state is active"
				);
				None
			} else {
				*active = Some(self.clone());
				Some(StateEnterGuard(PhantomData))
			}
		})
	}

	pub fn enter(&self) -> StateEnterGuard {
		self.try_enter().expect("entered state already exists")
	}
	pub fn try_enter(&self) -> Option<StateEnterGuard> {
		STATE.with_borrow_mut(|v| {
			if v.is_none() {
				*v = Some(self.clone());
				Some(StateEnterGuard(PhantomData))
			} else {
				None
			}
		})
	}
	/// Should only be called with path retrieved from [`resolve_path`], may panic otherwise
	pub fn import_resolved_str(&self, path: SourcePath) -> Result<IStr> {
		let mut file_cache = self.file_cache();
		let mut file = file_cache.entry(path.clone());

		let file = match file {
			Entry::Occupied(ref mut d) => d.get_mut(),
			Entry::Vacant(v) => {
				let data = self.import_resolver().load_file_contents(&path)?;
				v.insert(FileData::new_string(
					std::str::from_utf8(&data)
						.map_err(|_| ImportBadFileUtf8(path.clone()))?
						.into(),
				))
			}
		};
		Ok(file
			.get_string()
			.ok_or_else(|| ImportBadFileUtf8(path.clone()))?)
	}
	/// Should only be called with path retrieved from [`resolve_path`], may panic otherwise
	pub fn import_resolved_bin(&self, path: SourcePath) -> Result<IBytes> {
		let mut file_cache = self.file_cache();
		let mut file = file_cache.entry(path.clone());

		let file = match file {
			Entry::Occupied(ref mut d) => d.get_mut(),
			Entry::Vacant(v) => {
				let data = self.import_resolver().load_file_contents(&path)?;
				v.insert(FileData::new_bytes(data.as_slice().into()))
			}
		};
		if let Some(str) = &file.bytes {
			return Ok(str.clone());
		}
		if file.bytes.is_none() {
			file.bytes = Some(
				file.string
					.as_ref()
					.expect("either string or bytes should be set")
					.clone()
					.cast_bytes(),
			);
		}
		Ok(file.bytes.as_ref().expect("just set").clone())
	}
	/// Should only be called with path retrieved from [`resolve_path`], may panic otherwise
	pub fn import_resolved(&self, path: SourcePath) -> Result<Val> {
		let mut file_cache = self.file_cache();
		let mut file = file_cache.entry(path.clone());

		let file = match file {
			Entry::Occupied(ref mut d) => d.get_mut(),
			Entry::Vacant(v) => {
				let data = self.import_resolver().load_file_contents(&path)?;
				v.insert(FileData::new_string(
					std::str::from_utf8(&data)
						.map_err(|_| ImportBadFileUtf8(path.clone()))?
						.into(),
				))
			}
		};
		match &file.evaluated {
			Some(CachedEvaluation::WeakObj(weak)) => {
				if let Some(obj) = weak.upgrade() {
					return Ok(Val::Obj(obj));
				}
				// Weak expired — fall through to re-evaluate
				file.evaluated = None;
			}
			Some(CachedEvaluation::Other(val)) => return Ok(val.clone()),
			None => {}
		}
		let code = file
			.get_string()
			.ok_or_else(|| ImportBadFileUtf8(path.clone()))?;
		let file_name = Source::new(path.clone(), code.clone());
		let parsed = file.parsed.clone();
		let prepared = file.prepared.clone();
		// RELAXED: Allow re-importing files during evaluation to support lazy evaluation patterns.
		// In Jsonnet, it's valid to have apparent "circular" imports as long as they're in lazy
		// thunks that don't get evaluated. For example:
		//   { value: if cond then (import 'self.libsonnet').other else 42 }
		// The original check was too strict and prevented legitimate patterns that Go Tanka handles.
		// Real infinite recursion is still caught by:
		// 1. Thunk Pending state (val.rs)
		// 2. Stack depth limits (stack.rs)
		// 3. Pending value access (dynamic.rs)
		// if file.evaluating {
		// 	bail!(InfiniteRecursionDetected)
		// }
		file.evaluating = true;
		// Dropping file cache guard here, as evaluation may use this map too
		drop(file_cache);
		let (externals, thunks) = self.create_default_context(file_name.clone()).build();
		let prepared_cache = self.0.prepared_import_cache.as_ref();
		let cached = prepared
			.filter(|prepared| prepared.externals == externals)
			.map(|prepared| prepared.lir)
			.or_else(|| prepared_cache.and_then(|cache| cache.get(&path, &code, &externals)));
		let lir = if let Some(lir) = cached {
			lir
		} else {
			let parsed = if let Some(parsed) = parsed {
				parsed
			} else {
				let parsed = Rc::new(parse_jsonnet(&code, file_name.clone()).map_err(|e| {
					let span = e.location.clone();
					let mut err = Error::from(ImportSyntaxError {
						path: file_name,
						error: Box::new(e),
					});
					err.trace_mut().0.push(StackTraceElement {
						location: Some(span),
						desc: "parse imported".to_string(),
					});
					err
				})?);
				if prepared_cache.is_none() {
					self.file_cache()
						.get_mut(&path)
						.expect("file is loaded")
						.parsed = Some(parsed.clone());
				}
				parsed
			};
			let report = analyze_root(&parsed, externals.clone());
			if report.errored {
				return Err(StaticAnalysisError(report.diagnostics_list).into());
			}
			debug_assert_eq!(report.root_shape.n_locals as usize, thunks.len());
			debug_assert!(report.root_shape.captures.is_empty());
			let lir = Rc::new(report.lir);
			if let Some(cache) = prepared_cache {
				cache.insert(path.clone(), code, externals.clone(), lir.clone());
			}
			lir
		};
		if prepared_cache.is_some() {
			// Shared eviction must not make weak-object reimports in this state
			// repeat parsing and analysis of a file it already loaded.
			self.file_cache()
				.get_mut(&path)
				.expect("file is loaded")
				.prepared = Some(PreparedImport {
				externals,
				lir: lir.clone(),
			});
		}
		let ctx = Context::root(thunks);
		let res = evaluate::evaluate(ctx, &lir);

		let mut file_cache = self.file_cache();
		let mut file = file_cache.entry(path);

		let Entry::Occupied(file) = &mut file else {
			unreachable!("this file was just here")
		};
		let file = file.get_mut();
		file.evaluating = false;
		match res {
			Ok(v) => {
				file.evaluated = Some(match &v {
					Val::Obj(obj) => CachedEvaluation::WeakObj(obj.clone().downgrade()),
					other => CachedEvaluation::Other(other.clone()),
				});
				Ok(v)
			}
			Err(e) => Err(e),
		}
	}

	/// Has same semantics as `import 'path'` called from `from` file
	pub fn import_from(&self, from: &SourcePath, path: impl AsPathLike) -> Result<Val> {
		let resolved = self.resolve_from(from, &path)?;
		self.import_resolved(resolved)
	}
	pub fn import(&self, path: impl AsPathLike) -> Result<Val> {
		let resolved = self.resolve_from_default(&path)?;
		self.import_resolved(resolved)
	}

	/// Creates context with all passed global variables
	pub fn create_default_context(&self, source: Source) -> InitialContextBuilder {
		self.create_default_context_with(source, &())
	}

	/// Creates context with all passed global variables, calling custom modifier
	pub fn create_default_context_with(
		&self,
		source: Source,
		context_initializer: &dyn ContextInitializer,
	) -> InitialContextBuilder {
		let default_initializer = self.context_initializer();
		let mut builder = InitialContextBuilder::new();
		default_initializer.populate(source.clone(), &mut builder);
		context_initializer.populate(source, &mut builder);

		builder
	}
}

/// Internals
impl State {
	fn file_cache(&self) -> RefMut<'_, EvalMap<SourcePath, FileData>> {
		self.0.file_cache.borrow_mut()
	}

	/// Clears thread-local caches and resets transient state.
	/// Call between evaluations to release memory held by the file cache
	/// and other accumulated thread-local data.
	pub fn clear_thread_local_state(&self) {
		self.file_cache().clear();
		reset_obj_thread_locals();
		manifest::set_use_go_style_floats(false);
	}
}
/// Executes code creating a new stack frame, to be replaced with try{}
pub fn in_frame<T>(
	e: CallLocation<'_>,
	frame_desc: impl FnOnce() -> String,
	f: impl FnOnce() -> Result<T>,
) -> Result<T> {
	let _guard = check_depth()?;

	f().with_description_src(e, frame_desc)
}

/// Executes code creating a new stack frame, to be replaced with try{}
pub fn in_description_frame<T>(
	frame_desc: impl FnOnce() -> String,
	f: impl FnOnce() -> Result<T>,
) -> Result<T> {
	let _guard = check_depth()?;

	f().with_description(frame_desc)
}

#[derive(Trace)]
pub struct InitialUnderscore(pub Thunk<Val>);
impl ContextInitializer for InitialUnderscore {
	fn populate(&self, _for_file: Source, builder: &mut InitialContextBuilder) {
		builder.bind("_", self.0.clone());
	}

	fn as_any(&self) -> &dyn Any {
		self
	}
}

pub struct PreparedSnippet {
	lir: LExpr,
	thunks: Vec<Thunk<Val>>,
}

/// Raw methods evaluate passed values but don't perform TLA execution
impl State {
	/// Parses and analyses the given snippet with a custom context
	/// modifier.
	pub fn prepare_snippet_with(
		&self,
		name: impl Into<IStr>,
		code: impl Into<IStr>,
		context_initializer: &dyn ContextInitializer,
	) -> Result<PreparedSnippet> {
		let code = code.into();
		let source = Source::new_virtual(name.into(), code.clone());
		let parsed = parse_jsonnet(&code, source.clone()).map_err(|e| ImportSyntaxError {
			path: source.clone(),
			error: Box::new(e),
		})?;
		let (externals, thunks) = self
			.create_default_context_with(source, context_initializer)
			.build();
		let report = analyze_root(&parsed, externals);
		if report.errored {
			return Err(StaticAnalysisError(report.diagnostics_list).into());
		}
		debug_assert_eq!(report.root_shape.n_locals as usize, thunks.len());
		debug_assert!(report.root_shape.captures.is_empty());
		Ok(PreparedSnippet {
			lir: report.lir,
			thunks,
		})
	}
	/// Parses and analyses the given snippet
	pub fn prepare_snippet(
		&self,
		name: impl Into<IStr>,
		code: impl Into<IStr>,
	) -> Result<PreparedSnippet> {
		self.prepare_snippet_with(name, code, &())
	}
	pub fn evaluate_prepared_snippet(&self, prepared: &PreparedSnippet) -> Result<Val> {
		let ctx = Context::root(prepared.thunks.clone());
		evaluate::evaluate(ctx, &prepared.lir)
	}
	/// Parses and evaluates the given snippet with custom context modifier
	pub fn evaluate_snippet_with(
		&self,
		name: impl Into<IStr>,
		code: impl Into<IStr>,
		context_initializer: &dyn ContextInitializer,
	) -> Result<Val> {
		let prepared = self.prepare_snippet_with(name, code, context_initializer)?;
		self.evaluate_prepared_snippet(&prepared)
	}
	/// Parses and evaluates the given snippet
	pub fn evaluate_snippet(&self, name: impl Into<IStr>, code: impl Into<IStr>) -> Result<Val> {
		self.evaluate_snippet_with(name, code, &())
	}
}

/// Settings utilities
impl State {
	// Only panics in case of [`ImportResolver`] contract violation
	#[allow(clippy::missing_panics_doc)]
	pub fn resolve_from(&self, from: &SourcePath, path: &dyn AsPathLike) -> Result<SourcePath> {
		self.import_resolver().resolve_from(from, path)
	}
	#[allow(clippy::missing_panics_doc)]
	pub fn resolve_from_default(&self, path: &dyn AsPathLike) -> Result<SourcePath> {
		self.import_resolver().resolve_from_default(path)
	}
	pub fn import_resolver(&self) -> &dyn ImportResolver {
		&*self.0.import_resolver
	}
	pub fn context_initializer(&self) -> &dyn ContextInitializer {
		&*self.0.context_initializer.0
	}
}

impl State {
	pub fn builder() -> StateBuilder {
		StateBuilder::default()
	}
}

impl Default for State {
	fn default() -> Self {
		Self::builder().build()
	}
}

#[derive(Default)]
pub struct StateBuilder {
	prepared_import_cache: Option<PreparedImportCache>,
	import_resolver: Option<Rc<dyn ImportResolver>>,
	context_initializer: Option<CcContextInitializer>,
}
impl StateBuilder {
	/// Reuse parsed and analyzed imports across states on this thread.
	/// Runtime values and import resolution remain local to each state.
	pub fn prepared_import_cache(&mut self, cache: PreparedImportCache) -> &mut Self {
		self.prepared_import_cache = Some(cache);
		self
	}

	pub fn import_resolver(&mut self, import_resolver: impl ImportResolver) -> &mut Self {
		let _ = self.import_resolver.insert(Rc::new(import_resolver));
		self
	}
	pub fn context_initializer(
		&mut self,
		context_initializer: impl ContextInitializer + Trace,
	) -> &mut Self {
		let _ = self
			.context_initializer
			.insert(CcContextInitializer::new(context_initializer));
		self
	}
	pub fn build(self) -> State {
		self.build_inner(true)
	}
	fn build_inner(mut self, _evaluation_local: bool) -> State {
		#[cfg(feature = "scoped-arena")]
		let lazy_allocator = _evaluation_local.then(rtk_arena_allocator::SharedArenaAlloc::new);
		let file_cache = EvaluationStateInternals::empty_map(
			#[cfg(feature = "scoped-arena")]
			lazy_allocator.clone(),
		);
		State(Cc::new(EvaluationStateInternals {
			#[cfg(feature = "scoped-arena")]
			lazy_allocator,
			file_cache: RefCell::new(file_cache),
			prepared_import_cache: self.prepared_import_cache.take(),
			context_initializer: self
				.context_initializer
				.take()
				.unwrap_or_else(|| CcContextInitializer::new(())),
			import_resolver: self
				.import_resolver
				.take()
				.unwrap_or_else(|| Rc::new(DummyImportResolver)),
		}))
	}
}
