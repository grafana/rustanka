// Derived from jsonnet-bundler v0.6.0, Copyright 2018 jsonnet-bundler authors.
// SPDX-License-Identifier: Apache-2.0

mod git;
mod spec;
mod vendor;

use std::{
	fs::{self, OpenOptions},
	io,
	path::{Component, Path, PathBuf},
	sync::LazyLock,
};

use anyhow::{Context, Result, ensure};
use walkdir::WalkDir;

use spec::JsonnetFile;
use vendor::Vendor;

const MANIFEST: &str = "jsonnetfile.json";
const LOCKFILE: &str = "jsonnetfile.lock.json";

pub struct Bundler {
	workdir: PathBuf,
	vendor_dir: PathBuf,
	quiet: bool,
}

impl Bundler {
	pub fn new(workdir: PathBuf, vendor_dir: &Path, quiet: bool) -> Self {
		let vendor_dir = join(&workdir, &clean(vendor_dir));
		Self {
			workdir,
			vendor_dir,
			quiet,
		}
	}

	pub fn init(&self) -> Result<()> {
		let path = self.workdir.join(MANIFEST);
		let mut options = OpenOptions::new();
		#[cfg(unix)]
		{
			use std::os::unix::fs::OpenOptionsExt;
			options.mode(0o644);
		}
		let out = options
			.write(true)
			.create_new(true)
			.open(path)
			.map_err(|err| {
				if err.kind() == io::ErrorKind::AlreadyExists {
					anyhow::anyhow!("{MANIFEST} already exists")
				} else {
					err.into()
				}
			})?;
		JsonnetFile::empty().write(out)
	}

	pub fn install(&self, uris: &[String], single: bool, legacy_name: &str) -> Result<()> {
		let original = self.load(MANIFEST)?;
		let old_lock = match self.load(LOCKFILE) {
			Ok(file) => file,
			Err(err) if missing(&err) => JsonnetFile::empty(),
			Err(err) => return Err(err),
		};
		let mut manifest = JsonnetFile {
			dependencies: original.dependencies.clone(),
			legacy_imports: original.legacy_imports,
		};
		let mut locks = old_lock.dependencies.clone();
		ensure!(
			uris.len() <= 1 || legacy_name.is_empty(),
			"Cannot use --legacy-name with mutliple uris"
		);

		for uri in uris {
			let mut dep = spec::Dependency::parse(&self.workdir, uri)?;
			let key = dep.key(&self.workdir)?;
			if manifest
				.dependencies
				.get(&key)
				.is_some_and(|old| old.version == dep.version && old.source == dep.source)
			{
				continue;
			}
			dep.single = single;
			legacy_name.clone_into(&mut dep.name);
			locks.shift_remove(&key);
			manifest.dependencies.insert(key, dep);
		}

		let lock = Vendor::new(self)?
			.install(&manifest, locks)
			.context("failed to install packages")?;
		for (key, dep) in &mut manifest.dependencies {
			dep.clean_legacy_name(key);
		}
		if original != manifest {
			self.write(MANIFEST, &manifest)?;
		}
		if old_lock != lock {
			self.write(LOCKFILE, &lock)?;
		}
		Ok(())
	}

	pub fn update(&self, uris: &[String]) -> Result<()> {
		let manifest = self.load(MANIFEST)?;
		let mut locks = self.load(LOCKFILE)?.dependencies;
		if uris.is_empty() {
			locks.clear();
		} else {
			for uri in uris {
				let dep = spec::Dependency::parse(&self.workdir, uri)?;
				locks.shift_remove(&dep.key(&self.workdir)?);
			}
		}
		let lock = Vendor::new(self)?
			.install(&manifest, locks)
			.context("updating")?;
		self.write(LOCKFILE, &lock)
	}

	pub fn rewrite(&self) -> Result<()> {
		let lock = self.load(LOCKFILE).context(
			"The locks are required to compute the new import names. Make sure to run `rtk bundler install` first.",
		)?;
		let vendor = fs::metadata(&self.vendor_dir)?;
		let imports: std::collections::HashMap<_, _> = lock
			.dependencies
			.iter()
			.filter_map(|(key, dep)| {
				let legacy = dep.legacy_name(key);
				(legacy != key).then_some((legacy, key))
			})
			.collect();

		let mut files = Vec::new();
		let mut entries = WalkDir::new(&self.workdir).sort_by_file_name().into_iter();
		while let Some(entry) = entries.next() {
			let entry = entry?;
			if same_file(entry.path(), &entry.metadata()?, &self.vendor_dir, &vendor) {
				entries.skip_current_dir();
				continue;
			}
			if matches!(
				entry.path().extension().and_then(|ext| ext.to_str()),
				Some("jsonnet" | "libsonnet")
			) {
				files.push(entry.into_path());
			}
		}
		for path in files {
			let raw = fs::read(&path)?;
			let rewritten = rewrite_imports(&raw, &imports);
			if rewritten != raw {
				fs::write(path, rewritten)?;
			}
		}
		Ok(())
	}

	fn load(&self, name: &str) -> Result<JsonnetFile> {
		JsonnetFile::read(&self.workdir.join(name), &self.workdir)
			.with_context(|| format!("failed to load {name}"))
	}

	fn write(&self, name: &str, file: &JsonnetFile) -> Result<()> {
		let mut builder = tempfile::Builder::new();
		#[cfg(unix)]
		{
			use std::os::unix::fs::PermissionsExt;
			builder.permissions(fs::Permissions::from_mode(0o644));
		}
		let mut out = builder.tempfile_in(&self.workdir)?;
		file.write(out.as_file_mut())?;
		let path = self.workdir.join(name);
		// Preserve permissions when updating an existing file.
		if let Ok(meta) = fs::metadata(&path) {
			out.as_file().set_permissions(meta.permissions())?;
		}
		out.persist(path)
			.with_context(|| format!("updating {name}"))?;
		Ok(())
	}
}

fn rewrite_imports(raw: &[u8], imports: &std::collections::HashMap<&str, &String>) -> Vec<u8> {
	// jb uses the first import on a line to select a replacement and applies it to
	// every matching expression on that line. Keep the original quotes and bytes.
	static IMPORT: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
		regex::bytes::Regex::new(r#"(?mU-u)(import ["'])(.*)(/.*["'])"#)
			.expect("valid import regex")
	});
	let mut out = Vec::with_capacity(raw.len());
	for line in raw.split_inclusive(|byte| *byte == b'\n') {
		let replacement = IMPORT
			.captures(line)
			.and_then(|m| std::str::from_utf8(m.get(2)?.as_bytes()).ok())
			.and_then(|name| imports.get(name));
		if let Some(replacement) = replacement {
			let mut cursor = 0;
			for m in IMPORT.captures_iter(line) {
				let name = m.get(2).expect("import name capture");
				out.extend_from_slice(&line[cursor..name.start()]);
				out.extend_from_slice(replacement.as_bytes());
				cursor = name.end();
			}
			out.extend_from_slice(&line[cursor..]);
		} else {
			out.extend_from_slice(line);
		}
	}
	out
}

#[cfg(unix)]
fn same_file(_: &Path, entry: &fs::Metadata, _: &Path, vendor: &fs::Metadata) -> bool {
	use std::os::unix::fs::MetadataExt;
	entry.dev() == vendor.dev() && entry.ino() == vendor.ino()
}

#[cfg(not(unix))]
fn same_file(path: &Path, _: &fs::Metadata, vendor: &Path, _: &fs::Metadata) -> bool {
	path == vendor
}

fn missing(err: &anyhow::Error) -> bool {
	err.downcast_ref::<io::Error>()
		.is_some_and(|e| e.kind() == io::ErrorKind::NotFound)
}

fn join(base: &Path, path: &Path) -> PathBuf {
	// filepath.Join retains the first path's root even if the second starts with '/'.
	let relative = path
		.strip_prefix(Path::new(std::path::MAIN_SEPARATOR_STR))
		.unwrap_or(path);
	clean(&base.join(relative))
}

fn clean(path: &Path) -> PathBuf {
	let mut clean = PathBuf::new();
	for part in path.components() {
		match part {
			Component::CurDir => {}
			Component::ParentDir
				if matches!(clean.components().next_back(), Some(Component::Normal(_))) =>
			{
				clean.pop();
			}
			Component::ParentDir if clean.has_root() => {}
			part => clean.push(part),
		}
	}
	if clean.as_os_str().is_empty() {
		PathBuf::from(".")
	} else {
		clean
	}
}

fn symlink_dir(target: &Path, link: &Path) -> io::Result<()> {
	#[cfg(unix)]
	return std::os::unix::fs::symlink(target, link);
	#[cfg(windows)]
	return std::os::windows::fs::symlink_dir(target, link);
}

fn remove(path: &Path) -> io::Result<()> {
	match fs::symlink_metadata(path) {
		Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
		Ok(_) => fs::remove_file(path),
		Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
		Err(err) => Err(err),
	}
}
