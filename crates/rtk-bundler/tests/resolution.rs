#![cfg(unix)]

use std::{
	fs,
	path::{Path, PathBuf},
};

use rtk_bundler::Bundler;
use serde_json::{Value, json};

const MANIFEST: &str = "jsonnetfile.json";
const LOCKFILE: &str = "jsonnetfile.lock.json";

#[test]
fn resolves_a_shared_dependency_once_and_keeps_the_first_source() {
	let project = Project::new();
	project.package("left", &["first/shared"]);
	project.package("right", &["second/shared"]);
	project.package("left/first/shared", &[]);
	project.package("right/second/shared", &[]);
	let bundler = project.bundler();

	bundler
		.install(
			&["./packages/left".into(), "./packages/right".into()],
			false,
			"",
		)
		.unwrap();

	assert_eq!(
		fs::read_link(project.path("vendor/shared")).unwrap(),
		Path::new("../packages/left/first/shared")
	);
	assert_eq!(
		project.lock()["dependencies"],
		json!([
			{"source": {"local": {"directory": "packages/left"}}, "version": ""},
			{"source": {"local": {"directory": "packages/right"}}, "version": ""},
			{"source": {"local": {"directory": "first/shared"}}, "version": ""}
		])
	);
	let lock = fs::read(project.path(LOCKFILE)).unwrap();
	bundler.install(&[], false, "").unwrap();
	assert_eq!(fs::read(project.path(LOCKFILE)).unwrap(), lock);
}

#[test]
fn terminates_a_cycle_between_local_packages() {
	let project = Project::new();
	project.package("left", &["../right"]);
	project.package("right", &["../left"]);

	project
		.bundler()
		.install(&["./packages/left".into()], false, "")
		.unwrap();

	assert_eq!(
		project.lock()["dependencies"],
		json!([
			{"source": {"local": {"directory": "packages/left"}}, "version": ""},
			{"source": {"local": {"directory": "../right"}}, "version": ""}
		])
	);
	assert_eq!(
		fs::read_link(project.path("vendor/right")).unwrap(),
		Path::new("../packages/right")
	);
}

#[test]
fn single_skips_transitive_dependencies() {
	let project = Project::new();
	project.package("outer", &["../inner"]);
	project.package("inner", &[]);
	let bundler = project.bundler();

	bundler
		.install(&["./packages/outer".into()], true, "")
		.unwrap();
	bundler.install(&[], false, "").unwrap();

	assert!(!project.path("vendor/inner").exists());
	assert_eq!(
		project.lock()["dependencies"],
		json!([{
			"source": {"local": {"directory": "packages/outer"}},
			"version": "",
			"single": true
		}])
	);
}

#[test]
fn failed_resolution_keeps_the_manifest_and_lock_for_retry() {
	let project = Project::new();
	project.package("stable", &[]);
	project.package("outer", &["../missing"]);
	let bundler = project.bundler();
	bundler
		.install(&["./packages/stable".into()], false, "")
		.unwrap();
	let manifest = fs::read(project.path(MANIFEST)).unwrap();
	let lock = fs::read(project.path(LOCKFILE)).unwrap();

	let err = bundler
		.install(&["./packages/outer".into()], false, "")
		.unwrap_err();
	assert!(format!("{err:#}").contains("downloading missing"));
	assert_eq!(fs::read(project.path(MANIFEST)).unwrap(), manifest);
	assert_eq!(fs::read(project.path(LOCKFILE)).unwrap(), lock);

	project.package("missing", &[]);
	bundler
		.install(&["./packages/outer".into()], false, "")
		.unwrap();
	assert_eq!(project.lock()["dependencies"].as_array().unwrap().len(), 3);
	assert_eq!(
		fs::read_link(project.path("vendor/missing")).unwrap(),
		Path::new("../packages/missing")
	);
}

struct Project(tempfile::TempDir);

impl Project {
	fn new() -> Self {
		let project = Self(tempfile::tempdir().unwrap());
		project.bundler().init().unwrap();
		project
	}

	fn path(&self, path: &str) -> PathBuf {
		self.0.path().join(path)
	}

	fn bundler(&self) -> Bundler {
		Bundler::new(self.0.path().to_owned(), Path::new("vendor"), true)
	}

	fn package(&self, name: &str, dependencies: &[&str]) {
		let dir = self.path("packages").join(name);
		fs::create_dir_all(&dir).unwrap();
		let dependencies: Vec<_> = dependencies
			.iter()
			.map(|directory| json!({"source": {"local": {"directory": directory}}, "version": ""}))
			.collect();
		let manifest = json!({"version": 1, "dependencies": dependencies});
		fs::write(dir.join(MANIFEST), serde_json::to_vec(&manifest).unwrap()).unwrap();
	}

	fn lock(&self) -> Value {
		serde_json::from_slice(&fs::read(self.path(LOCKFILE)).unwrap()).unwrap()
	}
}
