// Derived from jsonnet-bundler v0.6.0, Copyright 2018 jsonnet-bundler authors.
// SPDX-License-Identifier: Apache-2.0

use std::{
	fs, io,
	path::{Path, PathBuf},
	sync::LazyLock,
};

use anyhow::{Context, Result, bail, ensure};
use indexmap::IndexMap;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::{clean, join};

pub(crate) type Dependencies = IndexMap<String, Dependency>;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct JsonnetFile {
	pub(crate) dependencies: Dependencies,
	pub(crate) legacy_imports: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JsonnetFileData {
	#[serde(default)]
	version: u32,
	dependencies: Option<Vec<Dependency>>,
	legacy_imports: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Dependency {
	pub(crate) source: Source,
	#[serde(default)]
	pub(crate) version: String,
	#[serde(default, skip_serializing_if = "String::is_empty")]
	pub(crate) sum: String,
	#[serde(default, skip_serializing_if = "std::ops::Not::not")]
	pub(crate) single: bool,
	#[serde(default, skip_serializing_if = "String::is_empty")]
	pub(crate) name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Source {
	Git(GitSource),
	Local { directory: PathBuf },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct GitSource {
	pub(crate) remote: String,
	#[serde(default)]
	pub(crate) subdir: String,
}

impl JsonnetFile {
	pub(crate) fn empty() -> Self {
		Self {
			dependencies: Dependencies::new(),
			legacy_imports: true,
		}
	}

	pub(crate) fn read(path: &Path, workdir: &Path) -> Result<Self> {
		Self::decode(&fs::read(path)?, workdir)
	}

	pub(crate) fn read_optional(path: &Path, workdir: &Path) -> Result<Option<Self>> {
		match Self::read(path, workdir) {
			Ok(file) => Ok(Some(file)),
			Err(err)
				if err
					.downcast_ref::<io::Error>()
					.is_some_and(|err| err.kind() == io::ErrorKind::NotFound) =>
			{
				Ok(None)
			}
			Err(err) => Err(err),
		}
	}

	fn decode(bytes: &[u8], workdir: &Path) -> Result<Self> {
		if bytes.is_empty() {
			return Ok(Self::empty());
		}
		let data: Option<JsonnetFileData> = serde_json::from_slice(bytes)?;
		let Some(data) = data else {
			return Ok(Self::empty());
		};
		ensure!(data.version <= 1, "jsonnetfile version unknown, update jb");
		let mut file = Self::empty();
		if data.version == 1 {
			file.legacy_imports = data.legacy_imports.unwrap_or(true);
		}
		for mut dep in data.dependencies.unwrap_or_default() {
			match &mut dep.source {
				Source::Git(source) => {
					let (parsed, _) = GitSource::parse(&source.remote)
						.with_context(|| format!("unable to parse git url `{}`", source.remote))?;
					source.remote = parsed.remote;
					if data.version == 0 && !source.subdir.is_empty() {
						source.subdir = clean(Path::new("/").join(&source.subdir).as_path())
							.to_string_lossy()
							.into_owned();
					}
					source.subdir = source.subdir.trim_start_matches('/').to_owned();
				}
				Source::Local { directory } if data.version == 0 => {
					*directory = clean(directory);
				}
				Source::Local { .. } => {}
			}
			file.dependencies.insert(dep.key(workdir)?, dep);
		}
		Ok(file)
	}

	pub(crate) fn write(&self, mut out: impl io::Write) -> Result<()> {
		let mut sorted: Vec<_> = self.dependencies.iter().collect();
		sorted.sort_unstable_by_key(|(key, _)| *key);
		let data = JsonnetFileData {
			version: 1,
			dependencies: Some(sorted.into_iter().map(|(_, dep)| dep.clone()).collect()),
			legacy_imports: Some(self.legacy_imports),
		};
		// Go's encoding/json escapes these characters even in a standalone file.
		let json = serde_json::to_string_pretty(&data)?
			.replace('&', "\\u0026")
			.replace('<', "\\u003c")
			.replace('>', "\\u003e")
			.replace('\u{2028}', "\\u2028")
			.replace('\u{2029}', "\\u2029");
		writeln!(out, "{json}")?;
		Ok(())
	}
}

impl Dependency {
	pub(crate) fn parse(workdir: &Path, uri: &str) -> Result<Self> {
		let (source, version) = if let Some((git, version)) = GitSource::parse(uri) {
			(Source::Git(git), version)
		} else if !uri.is_empty() && join(workdir, Path::new(uri)).is_dir() {
			(
				Source::Local {
					directory: clean(Path::new(uri)),
				},
				String::new(),
			)
		} else {
			bail!("Unable to parse package URI `{uri}`");
		};
		Ok(Self {
			source,
			version,
			sum: String::new(),
			single: false,
			name: String::new(),
		})
	}

	pub(crate) fn key(&self, workdir: &Path) -> Result<String> {
		let name = match &self.source {
			Source::Git(source) => source.key(),
			Source::Local { directory } => clean(&workdir.join(directory))
				.file_name()
				.context("invalid local package directory")?
				.to_string_lossy()
				.into_owned(),
		};
		ensure!(
			!name.is_empty()
				&& Path::new(&name)
					.components()
					.all(|p| matches!(p, std::path::Component::Normal(_))),
			"invalid package name: {name}"
		);
		Ok(name)
	}

	pub(crate) fn legacy_name<'a>(&'a self, key: &'a str) -> &'a str {
		if self.name.is_empty() {
			Self::default_legacy_name(key)
		} else {
			&self.name
		}
	}

	pub(crate) fn clean_legacy_name(&mut self, key: &str) {
		if self.name == Self::default_legacy_name(key) {
			self.name.clear();
		}
	}

	fn default_legacy_name(key: &str) -> &str {
		key.trim_end_matches('/').rsplit('/').next().unwrap_or(key)
	}
}

impl GitSource {
	fn parse(uri: &str) -> Option<(Self, String)> {
		// A .git suffix disambiguates nested repositories from package subdirectories.
		static PATTERNS: LazyLock<Vec<(&str, Vec<Regex>)>> = LazyLock::new(|| {
			let host = r"(?P<host>[a-zA-Z0-9][a-zA-Z0-9.\-]{1,61}[a-zA-Z0-9]\.[a-zA-Z]{2,})";
			let subgroup =
				format!(r"{host}/(?P<user>[-_~a-zA-Z0-9/.]+)/(?P<repo>[-_a-zA-Z0-9.]+)\.git");
			let https = format!(r"{host}/(?P<user>[-_~a-zA-Z0-9.]+)/(?P<repo>[-_a-zA-Z0-9.]+)");
			[
				(
					"ssh://git@",
					r"ssh://git@(?P<host>.+)/(?P<user>.+)/(?P<repo>.+).git",
				),
				(
					"ssh://git@",
					r"^git@(?P<host>.+):(?P<user>.+)/(?P<repo>.+).git",
				),
				("https://", subgroup.as_str()),
				("https://", https.as_str()),
			]
			.into_iter()
			.map(|(scheme, base)| {
				let patterns = [
					r"/(?P<subdir>.*)@(?P<version>.*)",
					r"/(?P<subdir>.*)",
					r"@(?P<version>.*)",
					"",
				]
				.map(|suffix| {
					Regex::new(&format!("{base}{suffix}")).expect("valid package URL regex")
				});
				(scheme, Vec::from(patterns))
			})
			.collect()
		});
		for (scheme, patterns) in &*PATTERNS {
			for pattern in patterns {
				if let Some(captures) = pattern.captures(uri) {
					let repo = &captures["repo"];
					let remote = format!(
						"{scheme}{}/{}/{repo}.git",
						&captures["host"], &captures["user"]
					);
					let subdir = captures
						.name("subdir")
						.map_or("", |m| m.as_str())
						.to_owned();
					let version = captures.name("version").map_or("", |m| m.as_str());
					return Some((
						Self { remote, subdir },
						if version.is_empty() {
							"master"
						} else {
							version
						}
						.to_owned(),
					));
				}
			}
		}
		None
	}

	fn key(&self) -> String {
		let remote = self.remote.split_once("://").expect("normalized remote").1;
		let remote = remote.strip_prefix("git@").unwrap_or(remote);
		let repo = remote
			.strip_suffix(".git")
			.expect("normalized repository suffix");
		if self.subdir.is_empty() {
			repo.to_owned()
		} else {
			format!("{repo}/{}", self.subdir)
		}
	}
}

#[cfg(test)]
mod tests {
	use super::GitSource;

	#[test]
	fn parses_jb_git_package_uris() {
		for (uri, remote, subdir, revision) in [
			(
				"github.com/org/repo",
				"https://github.com/org/repo.git",
				"",
				"master",
			),
			(
				"https://gitlab.example.com/team/subgroup/repo.git/lib/widget@release/v2",
				"https://gitlab.example.com/team/subgroup/repo.git",
				"lib/widget",
				"release/v2",
			),
			(
				"ssh://git@example.com/team/repo.git/widget@v1",
				"ssh://git@example.com/team/repo.git",
				"widget",
				"v1",
			),
			(
				"git@example.com:team/repo.git/widget@v1",
				"ssh://git@example.com/team/repo.git",
				"widget",
				"v1",
			),
		] {
			let (source, version) = GitSource::parse(uri).unwrap();
			assert_eq!(source.remote, remote, "{uri}");
			assert_eq!(source.subdir, subdir, "{uri}");
			assert_eq!(version, revision, "{uri}");
		}
	}
}
