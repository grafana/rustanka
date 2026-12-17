//! Builds the Go glue in `go/` for the target, in one of two ways, chosen by
//! the target and by nothing else. Either way Go's runtime cannot start by
//! itself: rtk starts it the first time go-jsonnet is used, so a process that
//! never selects go-jsonnet never runs any Go.
//!
//! **On Linux** the glue is a C archive in `OUT_DIR`, linked into the crate
//! statically. A Go C archive starts its runtime from a constructor: the one
//! entry Go's linker puts in the `.init_array` of the archive's `go.o`,
//! pointing at `_rt0_<goarch>_linux_lib`. The archive is post-processed with
//! `objcopy`, renaming that section to `rtk_jsonnet_go_init`. Linkers run only
//! sections *named* `.init_array` (and `.ctors`, `.preinit_array`), so nothing
//! calls it before `main`; and because the new name is a C identifier, the
//! linker defines `__start_rtk_jsonnet_go_init` and
//! `__stop_rtk_jsonnet_go_init` around it, which is how the crate finds the
//! entry to call. The archive is then checked to have exactly that shape, so
//! that a Go release that changes it fails the build rather than ship an rtk
//! that starts Go early.
//!
//! **Everywhere else** (macOS, the BSDs, Android, …) the renaming does not
//! apply — on macOS the constructor is in `__mod_init_func`, which dyld runs
//! by section type rather than by name — so the glue is a C shared library in
//! `OUT_DIR`, which the crate embeds and opens at runtime the first time
//! go-jsonnet is used; opening it is what starts Go. That cannot work in a
//! statically linked binary, which is refused, as it is off Unix.
//!
//! `--cfg rtk_jsonnet_go_test_shared_library` in `RUSTFLAGS` makes a Linux
//! build take the shared-library path, so that its code can be tested on the
//! machines there are. It is a test hook, not a way to choose a loader.
//!
//! Only with the `go-jsonnet` feature. Without it this script does nothing at
//! all — in particular it never looks for or runs `go` or `objcopy` — so that
//! a default build, `cargo test --all` included, needs neither. (Cargo hands a
//! build script its package's features as `cfg`s, which is how the `object`
//! build dependency stays optional.)
//!
//! Honoured overrides:
//!
//! - `GO`: the `go` binary to run, instead of the one on `PATH`.
//! - `CC_<target>`, `TARGET_CC`: the C compiler for the target, when
//!   cross-compiling. A native build leaves the choice to Go, which reads `CC`
//!   itself.
//! - `OBJCOPY_<target>`, `TARGET_OBJCOPY`: the `objcopy` for the target, when
//!   cross-compiling for Linux; otherwise, and failing those, `OBJCOPY`, then
//!   the `objcopy` on `PATH`. A host GNU `objcopy` does not read other
//!   architectures' objects; `llvm-objcopy` reads them all.
//!
//! Everything else Go reads from its environment (`GOPROXY`, `GOFLAGS`,
//! `GOCACHE`, `GOTOOLCHAIN`, …) reaches it untouched.

#![cfg_attr(not(feature = "go-jsonnet"), allow(dead_code))]

use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(feature = "go-jsonnet")]
use object::{Object, ObjectSection, ObjectSymbol, RelocationTarget};

/// The archive's name in `OUT_DIR`, as the link directive names it.
const LIBRARY: &str = "rtk_jsonnet_go_glue";

/// The shared library's file name in `OUT_DIR`, as the crate's
/// `include_bytes!` expects it.
const SHARED_LIBRARY: &str = "librtk_jsonnet_go.so";

/// The test hook's `cfg`, as Cargo hands it to a build script.
const TEST_SHARED_LIBRARY: &str = "CARGO_CFG_RTK_JSONNET_GO_TEST_SHARED_LIBRARY";

/// What Go's constructor section is renamed to. Kept in step with the
/// `__start_`/`__stop_` symbols in `src/ffi.rs`.
const START_SECTION: &str = "rtk_jsonnet_go_init";

fn main() {
	println!("cargo:rerun-if-changed=build.rs");
	println!("cargo::rustc-check-cfg=cfg(rtk_jsonnet_go_test_shared_library)");
	#[cfg(feature = "go-jsonnet")]
	Build::from_env().run();
}

/// How the glue reaches rtk, which is decided by the target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Loader {
	/// A C archive linked statically, whose runtime rtk starts by hand.
	Archive,
	/// A C shared library embedded in rtk and opened on first use.
	SharedLibrary,
}

impl Loader {
	/// The archive on Linux, unless the test hook asks for the shared
	/// library; the shared library everywhere else.
	fn for_target() -> Self {
		let linux = env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux");
		if linux && env::var_os(TEST_SHARED_LIBRARY).is_none() {
			Self::Archive
		} else {
			Self::SharedLibrary
		}
	}

	fn build_mode(self) -> &'static str {
		match self {
			Self::Archive => "-buildmode=c-archive",
			Self::SharedLibrary => "-buildmode=c-shared",
		}
	}

	fn file_name(self) -> String {
		match self {
			Self::Archive => format!("lib{LIBRARY}.a"),
			Self::SharedLibrary => SHARED_LIBRARY.to_owned(),
		}
	}

	fn ldflags(self) -> &'static str {
		match self {
			// Without DWARF, which would otherwise be most of the archive;
			// Go's own tracebacks still work.
			Self::Archive => "-ldflags=-w",
			// Embedded in every binary with the feature, so without the
			// symbol table and DWARF; Go's own tracebacks still work.
			Self::SharedLibrary => "-ldflags=-s -w",
		}
	}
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
	#[cfg(feature = "go-jsonnet")]
	fn run(&self) {
		println!("cargo:rerun-if-env-changed=CARGO_CFG_TARGET_OS");
		println!("cargo:rerun-if-env-changed={TEST_SHARED_LIBRARY}");
		match Loader::for_target() {
			Loader::Archive => {
				self.watch_sources();
				let archive = self.compile(Loader::Archive);
				self.neutralise(&archive);
				self.check_shape(&archive);
				println!("cargo:rustc-link-search=native={}", self.out_dir.display());
				println!("cargo:rustc-link-lib=static={LIBRARY}");
				// Beyond itself, the archive needs only libc and pthreads,
				// which every Rust binary on Linux already links for std.
			}
			Loader::SharedLibrary => {
				self.refuse_unloadable_targets();
				self.watch_sources();
				// Nothing is linked: the crate embeds the library.
				self.compile(Loader::SharedLibrary);
			}
		}
	}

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

	/// Build the glue the way `loader` needs it, returning where it is.
	fn compile(&self, loader: Loader) -> PathBuf {
		let (goos, goarch, variant) = self.go_target();
		let output = self.out_dir.join(loader.file_name());

		let mut command = Command::new(&self.go);
		command
			.current_dir(self.module_dir())
			.args([
				"build",
				loader.build_mode(),
				"-trimpath",
				"-buildvcs=false",
				"-mod=readonly",
				loader.ldflags(),
				"-o",
			])
			.arg(&output)
			.arg(".")
			.env("CGO_ENABLED", "1")
			.env("GOOS", goos)
			.env("GOARCH", goarch);
		if let Some((key, value)) = variant {
			command.env(key, value);
		}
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
				"`{} build {}` failed ({status}); see its output above",
				self.go.to_string_lossy(),
				loader.build_mode()
			));
		}
		output
	}

	/// Rename Go's constructor section, in place, so that nothing runs it.
	fn neutralise(&self, archive: &Path) {
		let objcopy = self.objcopy();
		let status = Command::new(&objcopy)
			.arg(format!("--rename-section=.init_array={START_SECTION}"))
			.arg(archive)
			.status()
			.unwrap_or_else(|error| {
				fail(&format!(
					"could not run `{}`: {error}\n\
					 The `go-jsonnet` feature needs objcopy (GNU binutils' or llvm-objcopy) to \
					 stop Go's runtime from starting before main. Install one, point the \
					 OBJCOPY environment variable at it, or build without the feature.",
					objcopy.to_string_lossy()
				))
			});
		if !status.success() {
			fail(&format!(
				"`{}` could not rename Go's constructor section in {} ({status}); see its \
				 output above. When cross-compiling, set OBJCOPY_{} to an objcopy for the \
				 target, or to llvm-objcopy.",
				objcopy.to_string_lossy(),
				archive.display(),
				self.target
			));
		}
	}

	/// Check that the archive holds no constructor at all, and exactly one
	/// renamed entry pointing at Go's library entry point.
	///
	/// This is what was verified against Go 1.26.4's runtime (`_rt0_amd64_lib`
	/// and `_rt0_arm64_lib` in `asm_*.s`, `sysargs` in `os_linux.go`), whose
	/// contract `src/ffi.rs` relies on; a Go that builds the archive any other
	/// way has to be looked at again before rtk can start it.
	#[cfg(feature = "go-jsonnet")]
	fn check_shape(&self, archive: &Path) {
		let (_, goarch, _) = self.go_target();
		let entry = format!("_rt0_{goarch}_linux_lib");
		let wrong = |problem: String| -> ! {
			fail(&format!(
				"the Go C archive {} is not shaped as rtk expects: {problem}. rtk starts Go's \
				 runtime itself, and must not link a constructor that would start it before \
				 main. Either objcopy did not rename the section, or this Go builds C archives \
				 differently from Go 1.26, which how rtk starts its runtime was verified \
				 against; that has to be re-verified against this Go's runtime first.",
				archive.display(),
			))
		};

		let data = fs::read(archive)
			.unwrap_or_else(|error| fail(&format!("reading {}: {error}", archive.display())));
		let members = object::read::archive::ArchiveFile::parse(&*data)
			.unwrap_or_else(|error| wrong(format!("not an archive ({error})")));
		let mut entries = Vec::new();
		for member in members.members() {
			let member = member.unwrap_or_else(|error| wrong(error.to_string()));
			let name = String::from_utf8_lossy(member.name()).into_owned();
			let bytes = member
				.data(&*data)
				.unwrap_or_else(|error| wrong(format!("{name}: {error}")));
			let file = object::File::parse(bytes)
				.unwrap_or_else(|error| wrong(format!("{name}: {error}")));
			for section in file.sections() {
				let section_name = section.name().unwrap_or_default();
				if [".init_array", ".preinit_array", ".ctors"]
					.iter()
					.any(|constructors| section_name.starts_with(constructors))
				{
					wrong(format!("{name} still has a {section_name} section"));
				}
				if section_name != START_SECTION {
					continue;
				}
				let pointer = if file.is_64() { 8 } else { 4 };
				if section.size() != pointer {
					wrong(format!(
						"{name}'s {START_SECTION} holds {} bytes, not one pointer",
						section.size()
					));
				}
				for (_, relocation) in section.relocations() {
					let target = match relocation.target() {
						RelocationTarget::Symbol(index) => file
							.symbol_by_index(index)
							.ok()
							.and_then(|symbol| symbol.name().ok().map(str::to_owned)),
						_ => None,
					};
					entries.push(target.unwrap_or_default());
				}
			}
		}
		if entries != [entry.as_str()] {
			wrong(format!(
				"its constructors point at {entries:?}, where one pointing at {entry} was \
				 expected"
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
				"the go-jsonnet feature cannot be built for {}: it is statically linked, \
				 and on this target go-jsonnet is a shared library rtk opens with dlopen, \
				 which a static binary cannot do. Build for a dynamically linked target, or \
				 without the feature.",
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

	/// Cargo's target triple in Go's terms: `GOOS`, `GOARCH`, and the
	/// instruction set variable to set with it, if any.
	fn go_target(
		&self,
	) -> (
		&'static str,
		&'static str,
		Option<(&'static str, &'static str)>,
	) {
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
		let (goarch, variant) = match (arch, self.target.as_str()) {
			("armv5te", _) => ("arm", Some(("GOARM", "5,softfloat"))),
			(_, "arm-unknown-linux-gnueabi" | "arm-unknown-linux-musleabi") => {
				("arm", Some(("GOARM", "6,softfloat")))
			}
			(_, "arm-unknown-linux-gnueabihf" | "arm-unknown-linux-musleabihf") => {
				("arm", Some(("GOARM", "6,hardfloat")))
			}
			("armv7" | "thumbv7neon", target) if target.ends_with("eabihf") => {
				("arm", Some(("GOARM", "7,hardfloat")))
			}
			("armv7", target) if target.ends_with("eabi") || target.ends_with("-ohos") => {
				("arm", Some(("GOARM", "7,softfloat")))
			}
			("i586", _) => ("386", Some(("GO386", "softfloat"))),
			("i686", _) => ("386", Some(("GO386", "sse2"))),
			("x86_64", _) => ("amd64", None),
			("aarch64" | "arm64", _) => ("arm64", None),
			("riscv64gc" | "riscv64", _) => ("riscv64", None),
			("powerpc64le", _) => ("ppc64le", None),
			("powerpc64", _) => ("ppc64", None),
			("s390x", _) => ("s390x", None),
			("loongarch64", _) => ("loong64", None),
			// Any other ARM off Linux, with Go's default instruction set, as
			// before Linux had a mapping of its own. On Linux an ARM without
			// one above is refused rather than guessed at.
			(arch, _)
				if goos != "linux" && (arch.starts_with("arm") || arch.starts_with("thumbv7")) =>
			{
				("arm", None)
			}
			_ => fail(&format!(
				"the go-jsonnet feature has no Go architecture and instruction set mapping for {}",
				self.target
			)),
		};
		(goos, goarch, variant)
	}

	/// A tool for the target named the way the `cc` crate looks for one, when
	/// cross-compiling.
	fn cross_tool(&self, tool: &str) -> Option<OsString> {
		if self.target == self.host {
			return None;
		}
		let names = [
			format!("{tool}_{}", self.target),
			format!("{tool}_{}", self.target.replace('-', "_")),
			format!("TARGET_{tool}"),
		];
		for name in &names {
			println!("cargo:rerun-if-env-changed={name}");
		}
		names.iter().find_map(env::var_os)
	}

	/// The C compiler to hand Go when cross-compiling.
	fn cross_compiler(&self) -> Option<OsString> {
		let compiler = self.cross_tool("CC");
		if compiler.is_none() && self.target != self.host {
			println!(
				"cargo:warning=cross-compiling go-jsonnet for {} without CC_{} or TARGET_CC set; \
				 Go will use its default C compiler, which is unlikely to target it",
				self.target, self.target
			);
		}
		compiler
	}

	fn objcopy(&self) -> OsString {
		println!("cargo:rerun-if-env-changed=OBJCOPY");
		self.cross_tool("OBJCOPY")
			.or_else(|| env::var_os("OBJCOPY"))
			.unwrap_or_else(|| "objcopy".into())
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

#[test]
fn arm_and_x86_targets_select_their_instruction_sets() {
	for (target, expected) in [
		(
			"armv5te-unknown-linux-gnueabi",
			("arm", "GOARM", "5,softfloat"),
		),
		("arm-unknown-linux-gnueabi", ("arm", "GOARM", "6,softfloat")),
		(
			"arm-unknown-linux-gnueabihf",
			("arm", "GOARM", "6,hardfloat"),
		),
		(
			"armv7-unknown-linux-gnueabihf",
			("arm", "GOARM", "7,hardfloat"),
		),
		("i586-unknown-linux-gnu", ("386", "GO386", "softfloat")),
		("i686-unknown-linux-gnu", ("386", "GO386", "sse2")),
	] {
		let build = Build {
			target: target.into(),
			manifest_dir: PathBuf::new(),
			host: String::new(),
			out_dir: PathBuf::new(),
			go: OsString::new(),
		};
		let (goos, arch, variant) = build.go_target();
		let (key, value) = variant.unwrap();
		assert_eq!(goos, "linux", "{target}");
		assert_eq!((arch, key, value), expected, "{target}");
	}
}

#[test]
fn other_operating_systems_keep_their_go_names() {
	for (target, expected) in [
		("aarch64-apple-darwin", ("darwin", "arm64")),
		("x86_64-apple-darwin", ("darwin", "amd64")),
		("x86_64-unknown-freebsd", ("freebsd", "amd64")),
		("x86_64-unknown-netbsd", ("netbsd", "amd64")),
		("aarch64-unknown-openbsd", ("openbsd", "arm64")),
		("aarch64-linux-android", ("android", "arm64")),
		("x86_64-unknown-illumos", ("illumos", "amd64")),
		("armv7-unknown-freebsd", ("freebsd", "arm")),
	] {
		let build = Build {
			target: target.into(),
			manifest_dir: PathBuf::new(),
			host: String::new(),
			out_dir: PathBuf::new(),
			go: OsString::new(),
		};
		let (goos, goarch, _) = build.go_target();
		assert_eq!((goos, goarch), expected, "{target}");
	}
}
