#[cfg(feature = "benchmarking")]
pub mod benchmarking;
mod discover;
mod engine;
pub mod export;
mod metadata;

pub use discover::{Discover, Discovered, Search};
pub use engine::Engine;

#[derive(Debug, thiserror::Error)]
pub enum Error {
	#[error(transparent)]
	Io(#[from] std::io::Error),
	#[error(transparent)]
	Json(#[from] serde_json::Error),
	#[error("a jpath error occurred")]
	JPath(#[from] rtk_jsonnet::jpath::Error),
	#[error(transparent)]
	Evaluation(#[from] rtk_jsonnet::Error),
	/// A failure that happened on another thread.
	///
	/// Jsonnet's stack traces are `Rc`-based, so an error cannot leave the thread
	/// that raised it; what crosses is what it said.
	#[error("{0}")]
	Rendered(String),
	#[error(transparent)]
	UnrepresentableEntrypoint(#[from] UnrepresentableEntrypoint),
}

/// An entrypoint whose path cannot be written into Jsonnet source.
///
/// Evaluating an environment imports its entrypoint by name, and a Jsonnet
/// string holds only Unicode. A path that is not valid UTF-8 has no spelling
/// there, and a lossy one names a different file: `\xff` becomes U+FFFD, which
/// a sibling may well be called.
#[derive(Debug, thiserror::Error)]
#[error("the entrypoint '{}' is not valid UTF-8, so it cannot be imported", path.display())]
pub struct UnrepresentableEntrypoint {
	pub path: std::path::PathBuf,
}

pub use rtk_masterminds::TANKA_COMPATIBLE_VERSION;
