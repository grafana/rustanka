// Derived from jsonnet-bundler v0.6.0, Copyright 2018 jsonnet-bundler authors.
// SPDX-License-Identifier: Apache-2.0

use std::{
	collections::HashSet,
	fs::{self, File},
	io::{self, BufRead, BufReader},
	path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use sha2::{Digest as _, Sha256};
use walkdir::WalkDir;

use crate::{
	Bundler, MANIFEST, git, join, missing, remove,
	spec::{Dependencies, Dependency, JsonnetFile, Source},
	symlink_dir,
};

pub(crate) struct Vendor<'a> {
	bundler: &'a Bundler,
	// A sibling temp directory keeps downloads on the same filesystem and outside
	// the tree that a completed install prunes.
	staging: tempfile::TempDir,
}

struct Resolution<'a> {
	vendor: &'a Vendor<'a>,
	locks: Dependencies,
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
		Ok(Self { bundler, staging })
	}

	pub(crate) fn install(
		&self,
		manifest: &JsonnetFile,
		locks: Dependencies,
	) -> Result<JsonnetFile> {
		let mut resolution = Resolution {
			vendor: self,
			locks,
			expanded: HashSet::new(),
		};
		let mut dependencies = Dependencies::new();
		resolution.ensure(
			&manifest.dependencies,
			&self.bundler.workdir,
			&mut dependencies,
		)?;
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

	fn dir(&self) -> &Path {
		&self.bundler.vendor_dir
	}

	fn matches_lock(&self, key: &str, lock: &Dependency) -> bool {
		let dest = self.dir().join(key);
		match lock.source {
			Source::Git(_) => !lock.sum.is_empty() && hash_dir(&dest) == lock.sum,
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
		let dest = self.dir().join(key);
		// Never traverse an existing symlink to replace a package elsewhere.
		for dir in dest
			.ancestors()
			.skip(1)
			.take_while(|dir| *dir != self.dir())
		{
			ensure!(
				!dir.is_symlink(),
				"package parent is a symlink: {}",
				dir.display()
			);
		}

		match &dep.source {
			Source::Git(source) => {
				let download = tempfile::tempdir_in(self.staging.path())?;
				let (version, dir) =
					git::download(source, &dep.version, download.path(), self.bundler.quiet)?;
				let sum = hash_dir(&dir);
				ensure!(
					expected_sum.is_empty() || sum == expected_sum,
					"checksum mismatch for {key}. Expected {expected_sum} but got {sum}"
				);
				dep.version = version;
				dep.sum = sum;
				fs::create_dir_all(dest.parent().expect("package has a vendor parent"))?;
				remove(&dest)?;
				fs::rename(dir, dest)?;
			}
			Source::Local { directory } => {
				// A relative dependency is relative to the manifest that introduced it.
				let target = join(parent, directory);
				fs::metadata(&target).context("symlink destination path does not exist")?;
				let link =
					pathdiff::diff_paths(&target, self.dir()).unwrap_or_else(|| target.clone());
				remove(&dest)?;
				symlink_dir(&link, &dest)
					.context("failed to create symlink for local dependency")?;
				dep.version.clear();
				dep.sum.clear();
				eprintln!("LOCAL {key} -> {}", target.display());
			}
		}

		Ok(dep)
	}

	fn clean(&self, deps: &Dependencies) -> Result<()> {
		let mut entries = WalkDir::new(self.dir())
			.min_depth(1)
			.sort_by_file_name()
			.into_iter();
		while let Some(entry) = entries.next() {
			let entry = entry?;
			let path = entry.path();
			let relative = path
				.strip_prefix(self.dir())
				.expect("entry is under vendor");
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
			let link = self.dir().join(relative);
			let parent = link.parent().expect("legacy name has a vendor parent");
			ensure!(
				!parent
					.ancestors()
					.take_while(|dir| *dir != self.dir())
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
	fn ensure(
		&mut self,
		direct: &Dependencies,
		parent: &Path,
		installed: &mut Dependencies,
	) -> Result<()> {
		// Resolve every dependency at this level before descending. In a diamond,
		// the lock or the first dependency chosen for that name takes precedence.
		for (key, dep) in direct {
			if installed.contains_key(key) {
				continue;
			}
			let mut requested = dep.clone();
			let lock = self.locks.get(key);
			if let Some(lock) = lock {
				if self.vendor.matches_lock(key, lock) {
					installed.insert(key.clone(), lock.clone());
					continue;
				}
				requested.version.clone_from(&lock.version);
			}
			let sum = lock.map_or("", |lock| lock.sum.as_str());
			let resolved = self
				.vendor
				.fetch(key, requested, parent, sum)
				.with_context(|| format!("downloading {key}"))?;
			self.locks.insert(key.clone(), resolved.clone());
			installed.insert(key.clone(), resolved);
		}

		for key in direct.keys() {
			if installed[key].single || !self.expanded.insert(key.clone()) {
				continue;
			}
			let path = self.vendor.dir().join(key);
			let manifest =
				match JsonnetFile::read(&path.join(MANIFEST), &self.vendor.bundler.workdir) {
					Ok(manifest) => manifest,
					Err(err) if missing(&err) => continue,
					Err(err) => {
						return Err(err).with_context(|| format!("loading dependencies of {key}"));
					}
				};
			let parent: PathBuf = path.canonicalize()?;
			self.ensure(&manifest.dependencies, &parent, installed)?;
		}
		Ok(())
	}
}

fn hash_dir(dir: &Path) -> String {
	let mut hash = Sha256::new();
	// jb hashes concatenated file contents in depth-first lexical path order.
	// Its walk stops at the first unreadable entry, including a dangling symlink.
	for entry in WalkDir::new(dir).sort_by_file_name() {
		let Ok(entry) = entry else { break };
		if entry.file_type().is_dir() {
			continue;
		}
		if !entry.path().is_file() {
			break;
		}
		if File::open(entry.path())
			.and_then(|file| hash_file(file, &mut hash))
			.is_err()
		{
			break;
		}
	}
	STANDARD.encode(hash.finalize())
}

fn hash_file(file: File, hash: &mut Sha256) -> io::Result<()> {
	let mut file = BufReader::new(file);
	loop {
		let data = file.fill_buf()?;
		if data.is_empty() {
			return Ok(());
		}
		hash.update(data);
		let size = data.len();
		file.consume(size);
	}
}
