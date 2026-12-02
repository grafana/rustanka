// Derived from jsonnet-bundler v0.6.0, Copyright 2018 jsonnet-bundler authors.
// SPDX-License-Identifier: Apache-2.0

use std::{
	fs,
	path::{Path, PathBuf},
	process::{Command, Stdio},
};

use anyhow::{Context, Result, ensure};
use flate2::read::GzDecoder;
use reqwest::blocking::Client;

use crate::spec::GitSource;

pub(crate) fn download(
	source: &GitSource,
	version: &str,
	workdir: &Path,
	quiet: bool,
) -> Result<(String, PathBuf)> {
	let git = Git { workdir, quiet };
	ensure!(!version.starts_with('-'), "invalid git revision: {version}");
	if let Some(remote) = source.remote.strip_prefix("https://github.com/") {
		let remote = remote
			.strip_suffix(".git")
			.expect("normalized repository suffix");
		match git.archive(source, remote, version) {
			Ok(result) => return Ok(result),
			Err(err) => {
				eprintln!("archive install failed: {err:#}");
				eprintln!("retrying with git...");
			}
		}
	}
	git.checkout(source, version)
}

struct Git<'a> {
	workdir: &'a Path,
	quiet: bool,
}

impl Git<'_> {
	fn command(&self) -> Command {
		let mut command = Command::new("git");
		command.current_dir(self.workdir);
		if self.quiet {
			command.stdout(Stdio::null()).stderr(Stdio::null());
		} else {
			command.stderr(Stdio::inherit());
		}
		command
	}

	fn run(&self, args: &[&str]) -> Result<()> {
		let status = self.command().args(args).status().context("running git")?;
		ensure!(status.success(), "git {} failed with {status}", args[0]);
		Ok(())
	}

	fn stdout(&self, args: &[&str]) -> Result<String> {
		let output = self
			.command()
			.args(args)
			.stdout(Stdio::piped())
			.output()
			.context("running git")?;
		ensure!(
			output.status.success(),
			"git {} failed with {}",
			args[0],
			output.status
		);
		Ok(String::from_utf8(output.stdout)?)
	}

	fn checkout(&self, source: &GitSource, version: &str) -> Result<(String, PathBuf)> {
		self.run(&["init"])?;
		self.run(&["remote", "add", "origin", &source.remote])?;
		if self
			.run(&["fetch", "--tags", "--depth", "1", "origin", version])
			.is_err()
		{
			self.run(&["fetch", "origin"])?;
		}
		if !source.subdir.is_empty() {
			self.run(&["config", "core.sparsecheckout", "true"])?;
			fs::write(
				self.workdir.join(".git/info/sparse-checkout"),
				format!("{}/*\n", source.subdir),
			)?;
		}
		self.run(&["-c", "advice.detachedHead=false", "checkout", version])?;
		let commit = self.stdout(&["rev-parse", "HEAD"])?.trim().to_owned();
		fs::remove_dir_all(self.workdir.join(".git"))?;
		let package = self.workdir.join(&source.subdir);
		ensure!(
			package
				.ancestors()
				.take_while(|path| *path != self.workdir)
				.all(|path| !path.is_symlink()),
			"package subdirectory traverses a symlink: {}",
			source.subdir
		);
		ensure!(
			fs::symlink_metadata(&package)?.is_dir(),
			"unknown subdir: {}",
			source.subdir
		);
		Ok((commit, package))
	}

	fn archive(
		&self,
		source: &GitSource,
		remote: &str,
		version: &str,
	) -> Result<(String, PathBuf)> {
		let reference = self
			.stdout(&[
				"ls-remote",
				"--heads",
				"--tags",
				"--refs",
				"--quiet",
				&source.remote,
				version,
			])
			.unwrap_or_default();
		let sha = reference
			.split_whitespace()
			.next()
			.filter(|sha| is_commit_id(sha))
			.or_else(|| is_commit_id(version).then_some(version))
			.context("unable to resolve GitHub revision")?;
		let url = format!("https://github.com/{remote}/archive/{sha}.tar.gz");
		let _ = rustls::crypto::ring::default_provider().install_default();
		let response = Client::builder().build()?.get(&url).send()?;
		if !self.quiet {
			eprintln!("GET {url} {}", response.status().as_u16());
		}
		let response = response.error_for_status()?;
		let dest = tempfile::tempdir_in(self.workdir)?;
		let mut tar = tar::Archive::new(GzDecoder::new(response));
		let mut root = None;
		for entry in tar.entries()? {
			let mut entry = entry?;
			let path = entry.path()?;
			let mut components = path.components();
			let Some(std::path::Component::Normal(prefix)) = components.next() else {
				continue;
			};
			if !components.as_path().starts_with(&source.subdir) {
				continue;
			}
			root.get_or_insert_with(|| dest.path().join(prefix));
			ensure!(entry.unpack_in(dest.path())?, "invalid archive path");
		}
		let package = root
			.context("package subdirectory not found in archive")?
			.join(&source.subdir);
		ensure!(
			fs::symlink_metadata(&package)?.is_dir(),
			"package is not a directory"
		);
		let path = self.workdir.join("archive");
		fs::rename(package, &path)?;
		Ok((sha.to_owned(), path))
	}
}

fn is_commit_id(value: &str) -> bool {
	value.len() >= 40
		&& value
			.bytes()
			.all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}
