// Derived from jsonnet-bundler v0.6.0, Copyright 2018 jsonnet-bundler authors.
// SPDX-License-Identifier: Apache-2.0

use std::{
	collections::HashSet,
	fs::{self, File},
	io::{self, BufRead, BufReader},
	path::Path,
};

use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use sha2::{Digest as _, Sha256};
use walkdir::WalkDir;

#[cfg(unix)]
use std::os::unix::fs::symlink as symlink_dir;
#[cfg(windows)]
use std::os::windows::fs::symlink_dir;

use crate::{
	Bundler, MANIFEST, join,
	spec::{Dependencies, Dependency, JsonnetFile, Source},
};

pub(crate) struct Vendor<'a> {
	dir: &'a Path,
	workdir: &'a Path,
	quiet: bool,
	// A sibling temp directory keeps downloads on the same filesystem and outside
	// the tree that a completed install prunes.
	staging: tempfile::TempDir,
}

struct Resolution<'a> {
	vendor: &'a Vendor<'a>,
	locks: Dependencies,
	installed: Dependencies,
	expanded: HashSet<String>,
}

impl<'a> Vendor<'a> {
	pub(crate) fn new(bundler: &'a Bundler) -> Result<Self> {
		ensure!(
			!bundler.workdir.starts_with(&bundler.vendor_dir),
			"vendor directory must not contain the project directory"
		);
		// Refuse symlinks within the vendor path before any package can replace or
		// remove files there. Local dependency links themselves are handled below.
		for path in bundler.vendor_dir.ancestors() {
			if path == bundler.workdir {
				break;
			}
			ensure!(
				!path.is_symlink(),
				"vendor path is a symlink: {}",
				path.display()
			);
		}
		fs::create_dir_all(&bundler.vendor_dir).context("creating vendor folder")?;
		let parent = bundler
			.vendor_dir
			.parent()
			.expect("vendor directory has a parent");
		let staging = tempfile::Builder::new()
			.prefix(".rtk-bundler-")
			.tempdir_in(parent)?;
		Ok(Self {
			dir: &bundler.vendor_dir,
			workdir: &bundler.workdir,
			quiet: bundler.quiet,
			staging,
		})
	}

	pub(crate) fn install(
		&self,
		manifest: &JsonnetFile,
		locks: Dependencies,
	) -> Result<JsonnetFile> {
		let mut resolution = Resolution {
			vendor: self,
			locks,
			installed: Dependencies::new(),
			expanded: HashSet::new(),
		};
		resolution.ensure(&manifest.dependencies, self.workdir)?;
		let mut dependencies = resolution.installed;
		for (key, dep) in &mut dependencies {
			dep.clean_legacy_name(key);
		}
		self.clean(&dependencies)?;
		if manifest.legacy_imports {
			self.link_legacy(&dependencies)?;
		}
		Ok(JsonnetFile {
			dependencies,
			legacy_imports: false,
		})
	}

	fn matches_lock(&self, key: &str, lock: &Dependency) -> bool {
		let dest = self.dir.join(key);
		match lock.source {
			Source::Git(_) => !lock.sum.is_empty() && Self::checksum(&dest) == lock.sum,
			Source::Local { .. } => dest.exists(),
		}
	}

	fn fetch(
		&self,
		key: &str,
		mut dep: Dependency,
		parent: &Path,
		expected_sum: &str,
	) -> Result<Dependency> {
		let dest = self.dir.join(key);
		// Never traverse an existing symlink to replace a package elsewhere.
		for dir in dest.ancestors().skip(1).take_while(|dir| *dir != self.dir) {
			ensure!(
				!dir.is_symlink(),
				"package parent is a symlink: {}",
				dir.display()
			);
		}

		match &dep.source {
			Source::Git(source) => {
				let download = tempfile::tempdir_in(self.staging.path())?;
				let (version, dir) = source.download(&dep.version, download.path(), self.quiet)?;
				let sum = Self::checksum(&dir);
				ensure!(
					expected_sum.is_empty() || sum == expected_sum,
					"checksum mismatch for {key}. Expected {expected_sum} but got {sum}"
				);
				dep.version = version;
				dep.sum = sum;
				fs::create_dir_all(dest.parent().expect("package has a vendor parent"))?;
				Self::remove_package(&dest)?;
				fs::rename(dir, dest)?;
			}
			Source::Local { directory } => {
				// A relative dependency is relative to the manifest that introduced it.
				let target = join(parent, directory);
				fs::metadata(&target).context("symlink destination path does not exist")?;
				let link =
					pathdiff::diff_paths(&target, self.dir).unwrap_or_else(|| target.clone());
				Self::remove_package(&dest)?;
				symlink_dir(&link, &dest)
					.context("failed to create symlink for local dependency")?;
				dep.version.clear();
				dep.sum.clear();
				eprintln!("LOCAL {key} -> {}", target.display());
			}
		}

		Ok(dep)
	}

	fn remove_package(path: &Path) -> io::Result<()> {
		match fs::symlink_metadata(path) {
			Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
			Ok(_) => fs::remove_file(path),
			Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
			Err(err) => Err(err),
		}
	}

	fn checksum(dir: &Path) -> String {
		let mut hash = Sha256::new();
		// jb hashes concatenated file contents in depth-first lexical path order.
		// Its walk stops at the first unreadable entry, including a dangling symlink.
		'entries: for entry in WalkDir::new(dir).sort_by_file_name() {
			let Ok(entry) = entry else { break };
			if entry.file_type().is_dir() {
				continue;
			}
			if !entry.path().is_file() {
				break;
			}
			let Ok(file) = File::open(entry.path()) else {
				break;
			};
			let mut reader = BufReader::new(file);
			loop {
				let Ok(data) = reader.fill_buf() else {
					break 'entries;
				};
				if data.is_empty() {
					break;
				}
				hash.update(data);
				let size = data.len();
				reader.consume(size);
			}
		}
		STANDARD.encode(hash.finalize())
	}

	fn clean(&self, deps: &Dependencies) -> Result<()> {
		let mut entries = WalkDir::new(self.dir)
			.min_depth(1)
			.sort_by_file_name()
			.into_iter();
		while let Some(entry) = entries.next() {
			let entry = entry?;
			let path = entry.path();
			let relative = path.strip_prefix(self.dir).expect("entry is under vendor");
			let key = relative.to_string_lossy();
			if entry.file_type().is_dir() {
				// jb retains directories whose name is a prefix of a package, and
				// subdirectories of each installed package. Loose files stay in place.
				if !deps
					.keys()
					.any(|dep| key.starts_with(dep) || dep.starts_with(key.as_ref()))
				{
					fs::remove_dir_all(path)?;
					entries.skip_current_dir();
					if !key.starts_with(".tmp") {
						eprintln!("CLEAN {}", path.display());
					}
				}
			} else if entry.file_type().is_symlink()
				&& !deps
					.get(key.as_ref())
					.is_some_and(|dep| matches!(dep.source, Source::Local { .. }))
			{
				fs::remove_file(path)?;
			}
		}
		Ok(())
	}

	fn link_legacy(&self, deps: &Dependencies) -> Result<()> {
		for (key, dep) in deps {
			if matches!(dep.source, Source::Local { .. }) {
				continue;
			}
			let name = dep.legacy_name(key);
			let relative = Path::new(name);
			ensure!(
				relative
					.components()
					.all(|c| matches!(c, std::path::Component::Normal(_))),
				"invalid legacy name: {name}"
			);
			let link = self.dir.join(relative);
			let parent = link.parent().expect("legacy name has a vendor parent");
			ensure!(
				!parent
					.ancestors()
					.take_while(|dir| *dir != self.dir)
					.any(Path::is_symlink),
				"legacy name parent is a symlink: {name}"
			);
			match fs::symlink_metadata(&link) {
				Ok(meta) if meta.is_symlink() => {
					let owner = fs::read_link(&link)?;
					eprintln!(
						"WARN: cannot link '{key}' to '{}', because package '{}' already uses that name. The absolute import still works",
						link.display(),
						owner.display()
					);
				}
				Ok(_) => {
					eprintln!(
						"WARN: cannot link '{key}' to '{}', because the file/directory already exists. The absolute import still works.",
						link.display()
					);
				}
				Err(err) if err.kind() == io::ErrorKind::NotFound => {
					symlink_dir(Path::new(key), &link)?;
				}
				Err(err) => return Err(err.into()),
			}
		}
		Ok(())
	}
}

impl Resolution<'_> {
	fn ensure(&mut self, direct: &Dependencies, parent: &Path) -> Result<()> {
		// Resolve every dependency at this level before descending. In a diamond,
		// the lock or the first dependency chosen for that name takes precedence.
		for (key, dep) in direct {
			if self.installed.contains_key(key) {
				continue;
			}
			let mut requested = dep.clone();
			let lock = self.locks.get(key);
			if let Some(lock) = lock {
				if self.vendor.matches_lock(key, lock) {
					self.installed.insert(key.clone(), lock.clone());
					continue;
				}
				requested.version.clone_from(&lock.version);
			}
			let sum = lock.map_or("", |lock| lock.sum.as_str());
			let resolved = self
				.vendor
				.fetch(key, requested, parent, sum)
				.with_context(|| format!("downloading {key}"))?;
			self.installed.insert(key.clone(), resolved);
		}

		for key in direct.keys() {
			if self.installed[key].single || !self.expanded.insert(key.clone()) {
				continue;
			}
			let path = self.vendor.dir.join(key);
			let Some(manifest) =
				JsonnetFile::read_optional(&path.join(MANIFEST), self.vendor.workdir)
					.with_context(|| format!("loading dependencies of {key}"))?
			else {
				continue;
			};
			self.ensure(&manifest.dependencies, &path.canonicalize()?)?;
		}
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use std::fs;

	use super::Vendor;

	#[test]
	fn checksums_file_contents_in_jb_walk_order() {
		let package = tempfile::tempdir().unwrap();
		let root = package.path();
		fs::create_dir(root.join("b")).unwrap();
		fs::write(root.join("z.libsonnet"), b"third").unwrap();
		fs::write(root.join("b/main.libsonnet"), b"second").unwrap();
		fs::write(root.join("a.libsonnet"), b"first").unwrap();

		assert_eq!(
			Vendor::checksum(root),
			"49TAR3UgpyzIuJZKhjMwyFWMjkNrWDhoKb7A+fJyMkE="
		);
	}
}
