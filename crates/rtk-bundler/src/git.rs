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

impl GitSource {
	pub(crate) fn download(
		&self,
		version: &str,
		workdir: &Path,
		quiet: bool,
	) -> Result<(String, PathBuf)> {
		ensure!(!version.starts_with('-'), "invalid git revision: {version}");

		let git = |args: &[&str]| {
			let mut command = Command::new("git");
			command.current_dir(workdir).args(args);
			if quiet {
				command.stdout(Stdio::null()).stderr(Stdio::null());
			} else {
				command.stderr(Stdio::inherit());
			}
			command
		};
		let stdout = |args: &[&str]| -> Result<String> {
			let output = git(args)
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
		};

		if let Some(remote) = self.remote.strip_prefix("https://github.com/") {
			let remote = remote
				.strip_suffix(".git")
				.expect("normalized repository suffix");
			let reference = stdout(&[
				"ls-remote",
				"--heads",
				"--tags",
				"--refs",
				"--quiet",
				&self.remote,
				version,
			])
			.unwrap_or_default();
			let is_commit_id = |value: &str| {
				value.len() >= 40
					&& value
						.bytes()
						.all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
			};
			let sha = reference
				.split_whitespace()
				.next()
				.filter(|sha| is_commit_id(sha))
				.or_else(|| is_commit_id(version).then_some(version))
				.context("unable to resolve GitHub revision");
			let archive = sha.and_then(|sha| {
				let url = format!("https://github.com/{remote}/archive/{sha}.tar.gz");
				self.unpack_archive(&url, workdir, quiet)
					.map(|path| (sha.to_owned(), path))
			});
			match archive {
				Ok(result) => return Ok(result),
				Err(err) => {
					eprintln!("archive install failed: {err:#}");
					eprintln!("retrying with git...");
				}
			}
		}

		let run = |args: &[&str]| -> Result<()> {
			let status = git(args).status().context("running git")?;
			ensure!(status.success(), "git {} failed with {status}", args[0]);
			Ok(())
		};
		run(&["init"])?;
		run(&["remote", "add", "origin", &self.remote])?;
		if run(&["fetch", "--tags", "--depth", "1", "origin", version]).is_err() {
			run(&["fetch", "origin"])?;
		}
		if !self.subdir.is_empty() {
			run(&["config", "core.sparsecheckout", "true"])?;
			fs::write(
				workdir.join(".git/info/sparse-checkout"),
				format!("{}/*\n", self.subdir),
			)?;
		}
		run(&["-c", "advice.detachedHead=false", "checkout", version])?;
		let commit = stdout(&["rev-parse", "HEAD"])?.trim().to_owned();
		fs::remove_dir_all(workdir.join(".git"))?;
		let package = workdir.join(&self.subdir);
		ensure!(
			package
				.ancestors()
				.take_while(|path| *path != workdir)
				.all(|path| !path.is_symlink()),
			"package subdirectory traverses a symlink: {}",
			self.subdir
		);
		ensure!(
			fs::symlink_metadata(&package)?.is_dir(),
			"unknown subdir: {}",
			self.subdir
		);
		Ok((commit, package))
	}

	fn unpack_archive(&self, url: &str, workdir: &Path, quiet: bool) -> Result<PathBuf> {
		let _ = rustls::crypto::ring::default_provider().install_default();
		let response = Client::builder().build()?.get(url).send()?;
		if !quiet {
			eprintln!("GET {url} {}", response.status().as_u16());
		}
		let response = response.error_for_status()?;
		let dest = tempfile::tempdir_in(workdir)?;
		let mut tar = tar::Archive::new(GzDecoder::new(response));
		let mut root = None;
		for entry in tar.entries()? {
			let mut entry = entry?;
			let path = entry.path()?;
			let mut components = path.components();
			let Some(std::path::Component::Normal(prefix)) = components.next() else {
				continue;
			};
			if !components.as_path().starts_with(&self.subdir) {
				continue;
			}
			root.get_or_insert_with(|| dest.path().join(prefix));
			ensure!(entry.unpack_in(dest.path())?, "invalid archive path");
		}
		let package = root
			.context("package subdirectory not found in archive")?
			.join(&self.subdir);
		ensure!(
			fs::symlink_metadata(&package)?.is_dir(),
			"package is not a directory"
		);
		let path = workdir.join("archive");
		fs::rename(package, &path)?;
		Ok(path)
	}
}
