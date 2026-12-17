//! go-jsonnet, the interpreter Tanka itself uses, built through CGo.
//!
//! The Go glue in `go/` is built by the build script, but only with the
//! `go-jsonnet` feature. On Linux it is a C archive linked statically, with
//! the constructor that would start Go's runtime before `main` neutralised;
//! elsewhere it is a C shared library embedded in the crate. Either way Go's
//! runtime is started the first time an [`Implementation`] is constructed —
//! by calling its entry point, or by opening the library — so Go's runtime,
//! its threads and its signal handlers, only ever runs in a process that asked
//! for go-jsonnet. Without the feature this crate is a stub:
//! every type exists, so the engine dispatching to it needs no conditional
//! compilation, but [`Implementation::new`] fails with [`Error::Unavailable`],
//! so nothing is ever evaluated.
//!
//! Like the reference interpreter's C API, go-jsonnet hands back manifested
//! JSON, so values here are eager: every visible field has been forced before
//! Rust sees any of it, and hidden fields are gone.

mod evaluator;
mod ffi;
mod value;

pub use evaluator::{Evaluator, EvaluatorError, Flag};
pub use value::{Arguments, Array, Go, Object, Value, ValueDeserializer, ValueSerializer};

use thiserror::Error;

/// The go-jsonnet `go/go.mod` pins, which is the one Tanka v0.38.0 links.
pub const VERSION: &str = "v0.22.0";

#[derive(Debug, Error)]
pub enum Error {
	#[error(
		"go-jsonnet was selected, but this rtk was built without it. Rebuild rtk with the \
		 `go-jsonnet` feature (for example `cargo build -p rtk --features go-jsonnet`, which \
		 needs a Go toolchain with CGo), or choose another Jsonnet implementation"
	)]
	Unavailable,

	/// The embedded shared library could not be written out or opened, which
	/// can only happen off Linux. Remembered: the library is only ever opened
	/// once per process.
	#[error("{0}")]
	Load(String),

	#[error("embedded go-jsonnet version mismatch: expected {VERSION}, found {found}")]
	Version { found: String },

	/// go-jsonnet's own report, stack trace included, exactly as it formatted
	/// it. It already says what kind of error it is (`RUNTIME ERROR: …`), so it
	/// is shown as it is: this is also what an [`EvaluatorError`] turns back
	/// into, and a prefix would be repeated every time an error crosses that
	/// boundary.
	#[error("{0}")]
	Evaluation(String),

	/// A failure of rtk's glue rather than of the Jsonnet: a request Go could
	/// not read, or a Go panic.
	#[error("go-jsonnet glue: {0}")]
	Internal(String),

	#[error("{what} is not valid UTF-8, which go-jsonnet cannot be handed")]
	NotUtf8 { what: &'static str },

	#[error("reading go-jsonnet's output: {0}")]
	Output(#[from] serde_json::Error),
}

/// go-jsonnet, ready to create evaluators.
///
/// Holds no state: every evaluation builds a Go VM of its own. Constructing
/// the first one is what starts Go's runtime, and checks that it is the
/// go-jsonnet expected.
#[derive(Clone, Debug)]
pub struct Implementation {
	_loaded: (),
}

impl Implementation {
	/// Whether this build has go-jsonnet in it.
	pub const fn available() -> bool {
		cfg!(feature = "go-jsonnet")
	}

	/// go-jsonnet, or [`Error::Unavailable`] in a build without it.
	pub fn new() -> Result<Self, Error> {
		let found = ffi::version()?;
		if found != VERSION {
			return Err(Error::Version { found });
		}
		Ok(Self { _loaded: () })
	}
}
