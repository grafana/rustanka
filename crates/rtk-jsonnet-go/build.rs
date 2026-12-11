//! Builds the Go glue in `go/` into a C shared library in `OUT_DIR`, which the
//! crate embeds and opens at runtime the first time go-jsonnet is used. Nothing
//! is linked: a process that never selects go-jsonnet never starts Go's runtime.
//!
//! Only with the `go-jsonnet` feature. Without it this script does nothing at
//! all — in particular it never looks for or runs `go` — so that a default
//! build, `cargo test --all` included, needs no Go toolchain.
//!
//! Honoured overrides:
//!
//! - `GO`: the `go` binary to run, instead of the one on `PATH`.
//! - `CC_<target>`, `TARGET_CC`: the C compiler for the target, when
//!   cross-compiling. A native build leaves the choice to Go, which reads `CC`
//!   itself.
//!
//! Everything else Go reads from its environment (`GOPROXY`, `GOFLAGS`,
//! `GOCACHE`, `GOTOOLCHAIN`, …) reaches it untouched.

use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

/// The file name the crate's `include_bytes!` expects in `OUT_DIR`.
const LIBRARY: &str = "librtk_jsonnet_go.so";

fn main() {
	println!("cargo:rerun-if-changed=build.rs");
	if env::var_os("CARGO_FEATURE_GO_JSONNET").is_none() {
		return;
	}

	let build = Build::from_env();
	build.refuse_unloadable_targets();
	build.watch_sources();
	build.compile();
}

/// The target being built for, and where everything is.
struct Build {
	manifest_dir: PathBuf,
	out_dir: PathBuf,
	target: String,
	host: String,
	go: OsString,
}

impl Build {
	fn from_env() -> Self {
		println!("cargo:rerun-if-env-changed=GO");
		Self {
			manifest_dir: PathBuf::from(required("CARGO_MANIFEST_DIR")),
			out_dir: PathBuf::from(required("OUT_DIR")),
			target: required("TARGET"),
			host: required("HOST"),
			go: env::var_os("GO").unwrap_or_else(|| "go".into()),
		}
	}

	fn module_dir(&self) -> PathBuf {
		self.manifest_dir.join("go")
	}

	fn watch_sources(&self) {
		let module = self.module_dir();
		for name in ["go.mod", "go.sum"] {
			println!("cargo:rerun-if-changed={}", module.join(name).display());
		}
		// The directory too, so that adding a file is noticed.
		println!("cargo:rerun-if-changed={}", module.display());
		let entries = fs::read_dir(&module)
			.unwrap_or_else(|error| fail(&format!("reading {}: {error}", module.display())));
		for entry in entries {
			let path = entry
				.unwrap_or_else(|error| fail(&format!("reading {}: {error}", module.display())))
				.path();
			if path.extension().is_some_and(|extension| extension == "go") {
				println!("cargo:rerun-if-changed={}", path.display());
			}
		}
	}

	fn compile(&self) {
		let (goos, goarch) = self.go_target();
		let library = self.out_dir.join(LIBRARY);

		let mut command = Command::new(&self.go);
		command
			.current_dir(self.module_dir())
			.args([
				"build",
				"-buildmode=c-shared",
				"-trimpath",
				"-buildvcs=false",
				"-mod=readonly",
				// Embedded in every binary with the feature, so without the
				// symbol table and DWARF; Go's own tracebacks still work.
				"-ldflags=-s -w",
				"-o",
			])
			.arg(&library)
			.arg(".")
			.env("CGO_ENABLED", "1")
			.env("GOOS", goos)
			.env("GOARCH", goarch);
		if let Some(cc) = self.cross_compiler() {
			command.env("CC", cc);
		}

		let status = command.status().unwrap_or_else(|error| {
			fail(&format!(
				"could not run `{}`: {error}\n\
				 The `go-jsonnet` feature builds go-jsonnet into rtk and needs a Go toolchain \
				 (with CGo and a C compiler) to build. Install Go, point the GO environment \
				 variable at it, or build without the feature.",
				self.go.to_string_lossy()
			))
		});
		if !status.success() {
			fail(&format!(
				"`{} build -buildmode=c-shared` failed ({status}); see its output above",
				self.go.to_string_lossy()
			));
		}
	}

	/// The library is opened with `dlopen`, which a statically linked binary
	/// cannot do, and the loader only knows Unix.
	fn refuse_unloadable_targets(&self) {
		println!("cargo:rerun-if-env-changed=CARGO_CFG_TARGET_FEATURE");
		let features = env::var("CARGO_CFG_TARGET_FEATURE").unwrap_or_default();
		if features.split(',').any(|feature| feature == "crt-static") {
			fail(&format!(
				"the go-jsonnet feature cannot be built for {}: it is statically linked \
				 (as musl targets are by default), and go-jsonnet is a shared library rtk \
				 opens with dlopen, which a static binary cannot do. Build for a dynamically \
				 linked target, or without the feature.",
				self.target
			));
		}
		if env::var("CARGO_CFG_UNIX").is_err() {
			fail(&format!(
				"the go-jsonnet feature cannot be built for {}: rtk only knows how to open \
				 the go-jsonnet library on Unix",
				self.target
			));
		}
	}

	fn target_os(&self) -> &str {
		if self.target.contains("-apple-") {
			return "darwin";
		}
		for os in [
			"android",
			"linux",
			"freebsd",
			"netbsd",
			"openbsd",
			"dragonfly",
			"illumos",
			"solaris",
		] {
			if self.target.split('-').any(|part| part.starts_with(os)) {
				return os;
			}
		}
		fail(&format!(
			"the go-jsonnet feature does not know Go's name for {}'s operating system",
			self.target
		))
	}

	/// Cargo's target triple in Go's terms.
	fn go_target(&self) -> (&'static str, &'static str) {
		let goos = match self.target_os() {
			"android" => "android",
			"linux" => "linux",
			"darwin" => "darwin",
			"freebsd" => "freebsd",
			"netbsd" => "netbsd",
			"openbsd" => "openbsd",
			"dragonfly" => "dragonfly",
			"illumos" => "illumos",
			"solaris" => "solaris",
			_ => unreachable!("target_os only returns the names above"),
		};
		let arch = self.target.split('-').next().unwrap_or_default();
		let goarch = match arch {
			"x86_64" => "amd64",
			"aarch64" | "arm64" => "arm64",
			"i586" | "i686" => "386",
			"riscv64gc" | "riscv64" => "riscv64",
			"powerpc64le" => "ppc64le",
			"powerpc64" => "ppc64",
			"s390x" => "s390x",
			"loongarch64" => "loong64",
			arch if arch.starts_with("arm") || arch.starts_with("thumbv7") => "arm",
			_ => fail(&format!(
				"the go-jsonnet feature does not know Go's name for {}'s architecture",
				self.target
			)),
		};
		(goos, goarch)
	}

	/// The C compiler to hand Go when cross-compiling, named the way the `cc`
	/// crate looks for one.
	fn cross_compiler(&self) -> Option<OsString> {
		if self.target == self.host {
			return None;
		}
		let names = [
			format!("CC_{}", self.target),
			format!("CC_{}", self.target.replace('-', "_")),
			"TARGET_CC".to_owned(),
		];
		for name in &names {
			println!("cargo:rerun-if-env-changed={name}");
		}
		let compiler = names.iter().find_map(env::var_os);
		if compiler.is_none() {
			println!(
				"cargo:warning=cross-compiling go-jsonnet for {} without CC_{} or TARGET_CC set; \
				 Go will use its default C compiler, which is unlikely to target it",
				self.target, self.target
			);
		}
		compiler
	}
}

fn required(name: &str) -> String {
	env::var(name).unwrap_or_else(|_| fail(&format!("cargo did not set {name}")))
}

/// Stop the build with a message Cargo shows as an error.
fn fail(message: &str) -> ! {
	for line in message.lines() {
		println!("cargo::error={line}");
	}
	eprintln!("error: {message}");
	std::process::exit(1);
}
