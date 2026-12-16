//! Subprocess evaluator for Jsonnet-compatible command-line interpreters.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};

use serde_json::Value;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
	#[error("{0}")]
	Evaluation(String),

	#[error("running Jsonnet binary {executable}: {source}")]
	Launch {
		executable: PathBuf,
		#[source]
		source: io::Error,
	},

	#[error("Jsonnet binary {executable} failed ({status})\n{stderr}{stdout_separator}{stdout}", stdout_separator = if stderr.is_empty() || stdout.is_empty() { "" } else { "\n" })]
	Exit {
		executable: PathBuf,
		status: ExitStatus,
		stderr: String,
		stdout: String,
	},

	#[error("Jsonnet binary {executable} returned invalid JSON: {source}")]
	Output {
		executable: PathBuf,
		#[source]
		source: serde_json::Error,
	},
}

/// Runs an external interpreter and reads its manifested JSON.
#[derive(Debug)]
pub struct Evaluator {
	executable: PathBuf,
	flags: BTreeMap<String, String>,
	import_paths: Vec<PathBuf>,
	max_stack: Option<usize>,
	external_code: BTreeMap<String, String>,
	top_level_code: BTreeMap<String, String>,
}

impl Evaluator {
	pub fn new(executable: PathBuf, max_stack: Option<usize>) -> Self {
		Self {
			executable,
			flags: BTreeMap::new(),
			import_paths: Vec::new(),
			max_stack,
			external_code: BTreeMap::new(),
			top_level_code: BTreeMap::new(),
		}
	}

	/// Pass a long option by name or an option spelled with its leading dashes.
	/// An empty value passes the option by itself.
	pub fn with_flag(&mut self, name: &str, value: &str) {
		self.flags.insert(name.into(), value.into());
	}

	pub fn with_import_paths(&mut self, paths: Vec<PathBuf>) {
		self.import_paths = paths;
	}

	pub fn with_external_code(&mut self, key: &str, value: &str) {
		self.external_code.insert(key.into(), value.into());
	}

	pub fn with_external_variable(&mut self, key: &str, value: &str) {
		self.with_external_code(key, &serde_json::Value::from(value).to_string());
	}

	pub fn with_top_level_code(&mut self, key: &str, value: &str) {
		self.top_level_code.insert(key.into(), value.into());
	}

	pub fn with_top_level_argument(&mut self, key: &str, value: &str) {
		self.with_top_level_code(key, &serde_json::Value::from(value).to_string());
	}

	pub fn evaluate_file(self, path: &Path) -> Result<Value, Error> {
		self.evaluate(path.as_os_str(), false)
	}

	pub fn evaluate_snippet(self, snippet: &str) -> Result<Value, Error> {
		self.evaluate(OsStr::new(snippet), true)
	}

	fn evaluate(self, input: &OsStr, snippet: bool) -> Result<Value, Error> {
		let mut command = Command::new(&self.executable);
		for (name, value) in self.flags {
			if name.starts_with('-') {
				command.arg(name);
			} else {
				command.arg(format!("--{name}"));
			}
			if !value.is_empty() {
				command.arg(value);
			}
		}
		// The Jsonnet CLI searches -J paths from right to left.
		for path in self.import_paths.iter().rev() {
			command.arg("-J").arg(path);
		}
		if let Some(max_stack) = self.max_stack.filter(|&depth| depth > 0) {
			command.arg("--max-stack").arg(max_stack.to_string());
		}
		for (key, value) in self.external_code {
			command.arg("--ext-code").arg(format!("{key}={value}"));
		}
		for (key, value) in self.top_level_code {
			command.arg("--tla-code").arg(format!("{key}={value}"));
		}
		if snippet {
			command.arg("-e");
		}
		if input.as_encoded_bytes().starts_with(b"-") {
			command.arg("--");
		}
		let output = command
			.arg(input)
			.output()
			.map_err(|source| Error::Launch {
				executable: self.executable.clone(),
				source,
			})?;
		let stderr = String::from_utf8_lossy(&output.stderr);
		if !output.status.success() {
			return Err(Error::Exit {
				executable: self.executable,
				status: output.status,
				stderr: stderr.trim_end().to_owned(),
				stdout: String::from_utf8_lossy(&output.stdout)
					.trim_end()
					.to_owned(),
			});
		}
		if !stderr.is_empty() {
			tracing::info!("{}", stderr.trim_end());
		}
		rtk_jsonnet_eager::parse_json(&output.stdout).map_err(|source| Error::Output {
			executable: self.executable,
			source,
		})
	}
}
