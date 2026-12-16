# go-jsonnet binding

Embeds [go-jsonnet](https://github.com/google/go-jsonnet) `v0.22.0`, the interpreter Tanka v0.38.0 uses, in rtk through CGo. The glue in `go/` is a `package main` that binds go-jsonnet's Go VM API (`jsonnet.MakeVM()` and friends, not upstream's `c-bindings` libjsonnet wrapper). How it reaches rtk depends on the target, and on nothing else:

- **On Linux**, `build.rs` compiles it with `go build -buildmode=c-archive` into `OUT_DIR`, neutralises the constructor that would start Go's runtime before `main`, and links the archive statically, so rtk stays a single file, a fully static one included. rtk starts Go's runtime itself, the first time go-jsonnet is used.
- **Everywhere else** (macOS, the BSDs, Android, illumos), `build.rs` compiles it with `go build -buildmode=c-shared`, and the crate embeds the library and opens it the first time go-jsonnet is used, which is what starts Go's runtime. rtk is still a single file, but it cannot be a static one.

Both present the same functions to the rest of the crate (`src/ffi.rs`), and nothing above that knows which is in use. There is no feature, option or environment variable that chooses between them.

This crate implements `rtk_jsonnet_core::Implementation`, `Evaluator`, `Flag` and `EvaluatorError`. Its values, arrays, objects, arguments and serde adapters are the eager JSON ones in `rtk-jsonnet-eager`, shared with the reference backend.

## The `go-jsonnet` feature

Everything Go is behind the `go-jsonnet` feature, which is off by default here and in every crate that forwards it (`rtk-jsonnet`, `rtk-environments`, `rtk`). Without it the build script returns before looking for Go or `objcopy`, so a default build and `cargo test --all` need neither, and the crate compiles as a stub: its types exist, but `Implementation::new()` returns `Error::Unavailable`, whose message says how to rebuild. rtk never falls back to jrsonnet when go-jsonnet was asked for.

With the feature, building needs Go (1.24.5 or newer, per `go.mod`) with CGo and a C compiler, and, for Linux only, `objcopy` (GNU binutils' or `llvm-objcopy`). The module is built with `-mod=readonly` against the committed `go.mod` and `go.sum`; there is no vendoring, so the first build downloads go-jsonnet through `GOPROXY` unless it is already in the module cache. The build script honours:

- `GO`, the `go` binary to run instead of the one on `PATH`;
- `CC_<target>` and `TARGET_CC`, the C compiler to hand Go when cross-compiling (a native build leaves the choice to Go, which reads `CC` itself);
- `OBJCOPY_<target>` and `TARGET_OBJCOPY` when cross-compiling for Linux, then `OBJCOPY`, then the `objcopy` on `PATH`. A host GNU `objcopy` cannot read another architecture's objects; `llvm-objcopy` reads them all.

Cargo's `TARGET` is mapped to `GOOS` and `GOARCH`, including `GOARM` or `GO386` on supported 32-bit ARM and x86 targets. Linux takes the C archive (below); the other Unixes the shared library (further below). A statically linked target off Linux, or a target off Unix, is refused at build time.

What has been built and tested is Linux on x86-64 only: `x86_64-unknown-linux-gnu` (linked by rust-lld and by GNU ld) and `x86_64-unknown-linux-musl` (fully static, static-pie, GNU ld). Other Linux architectures, aarch64 included, are built the same way and have to pass the same build-time check, but none has been built yet, let alone run: aarch64 rests on reading Go's source, whose entry point there takes the same arguments.

**The shared-library path has never been run on a non-Linux machine.** It is the loader rtk used everywhere before the C archive, less its Linux-only memory-file branch, and on Linux it is run by the crate's tests through a test hook (below). For macOS it has only been type-checked (`aarch64-apple-darwin` and `x86_64-apple-darwin`, with and without the feature, the Go build stubbed out): no Go library has been built for macOS and nothing has been opened there. It needs a macOS CI job that builds with the feature and runs this crate's tests before it can be called supported.

## Starting Go on Linux

A Go C archive starts its runtime from a constructor: Go's linker puts one entry in the `.init_array` of the archive's `go.o`, pointing at `_rt0_<goarch>_linux_lib`, and it would run before `main` in every rtk with the feature, whichever implementation is selected. Its threads and signal handlers would then be in every process, and because Go's `SIGSEGV` handler would already be installed when Rust's runtime started, Rust would not install its stack overflow handler: a Rust stack overflow would die of a bare `SIGSEGV`. So:

- `build.rs` renames that section to `rtk_jsonnet_go_init` with `objcopy --rename-section`. Linkers only run sections *named* `.init_array` (or `.preinit_array`, `.ctors`), so nothing runs it; and because the name is a C identifier, the linker defines `__start_rtk_jsonnet_go_init` and `__stop_rtk_jsonnet_go_init` around it, which keeps it through `--gc-sections` and is how the crate finds the entry without naming a per-architecture symbol. Linking an archive that was not renamed fails, for want of those two symbols.
- It then checks the archive's shape and fails the build if it is not exactly that: no member may have a constructor section of any kind, and the renamed section must be one pointer, relocated against `_rt0_<goarch>_linux_lib`.
- The first `Implementation::new()` (any call into the library, in fact) starts the runtime by calling that entry, under a `Once`, from whichever thread gets there first. Others wait; starting twice would be fatal to Go (`fatal error: randinit twice`).

What the entry is handed is what Go's constructor gets from glibc, `argc` and `argv`, and what it does with them was traced in Go 1.26.4's runtime (the version this was verified against):

- `_rt0_amd64_lib` (`asm_amd64.s`) and `_rt0_arm64_lib` (`asm_arm64.s`) save them, call `libpreinit` on the calling thread, which installs Go's handlers for the synchronous signals, `SIGPIPE` and `SIGURG` after saving the ones it finds (`initsig` in `signal_unix.go`), and start a thread that runs `rt0_go` with them. Go 1.27.3 moves the middle into Go (`libInit`, `libinit.go`) with the same contract.
- `rt0_go` reads them as the kernel lays them out for `main`: `goargs` and `goenvs_unix` (`runtime1.go`) take `os.Args` from the first `argc` and the environment from after the NULL that follows, and `sysargs` (`os_linux.go`) walks past the environment's NULL to the auxiliary vector. When that holds no entries it reads `/proc/self/auxv` instead, which is what Go does whenever a loader did not hand it one.
- So rtk builds exactly that layout, from `std::env::args_os()` and the environment as it is at that moment, with an auxiliary vector that is only its terminator, and leaks it, because Go keeps pointers into it (`os.Args` and `GODEBUG` are not copied). Go therefore sees the environment as it was when go-jsonnet was first used; `GODEBUG`, `GOGC`, `GOMAXPROCS` and `GOTRACEBACK` are read from it. Without `/proc`, going by the source (this has not been run), Go still starts, finding the page size by probing and reading the clock without the vDSO.
- Exported functions block until the runtime is initialized (`_cgo_wait_runtime_init_done`, `runtime/cgo/gcc_libinit.c`). Called before the start they would wait forever, which is why every call into the library starts it first.

**This relies on Go runtime internals**, which nothing promises to keep: the constructor's section and target, and what the entry does with its arguments. The build-time shape check catches the first changing; the second is pinned only by the reading above and by `tests/runtime.rs`. A Go upgrade needs both looked at again.

## Starting Go elsewhere

Off Linux, the library is a C shared library built from the same Go source, embedded with `include_bytes!`. The first call into it writes it to a private temporary file, opens it with `dlopen` (`RTLD_NOW | RTLD_LOCAL`), and unlinks the file at once; the mapping outlives the name. Opening it runs its constructor, which starts Go's runtime the way the archive's entry point does on Linux; going by Go's source, the shared library's constructor calls the same `_rt0_<goarch>_<goos>_lib` entry with the arguments the loader hands constructors. It is opened once per process, under a `OnceLock`, and never closed: a Go runtime cannot be unloaded. A failure to write or open it is an `Error::Load`, remembered rather than retried.

On macOS this is the only way to keep Go from starting before `main`: a Go C archive's constructor lives in `__mod_init_func`, which dyld runs by the section's type rather than its name, so renaming it would not neutralise it.

## Before and after Go starts

A process that only ever evaluates with jrsonnet, the reference interpreter or an external binary therefore runs no Go: Go's code is linked in or embedded, but its runtime never starts, so there are no Go threads and the signal handlers are Rust's, exactly as without the feature. `tests/runtime.rs` checks each of these in a child process, on Linux, under both loaders:

- before go-jsonnet is used, the thread count is unchanged and the handlers are a plain Rust binary's: Rust's for `SIGSEGV` and `SIGBUS`, `SIGPIPE` ignored, the defaults for `SIGFPE` and `SIGURG`; after, Go's handler is installed for all five and Go's threads exist. A process that never uses Go exits as it would without it. Under the shared library, the library is also not mapped before go-jsonnet is used, and is mapped from exactly one file after;
- a Rust stack overflow on a small-stack thread reports `fatal runtime error: stack overflow` and aborts (`SIGABRT`), both before go-jsonnet is used and after an evaluation has started Go. Go saves the handler it finds and forwards faults outside Go code to it (`sigfwdgo`, the same for a C archive as for a shared library), so Rust's report survives Go's handlers;
- dozens of evaluations from several spawned threads racing to be first all succeed, which shows the runtime started once, from a thread other than the main one (and, under the shared library, that it was opened once).

How Go's handlers interact with a profiler's `SIGPROF` has not been checked.

## The boundary

- A request is one JSON document, passed as a pointer and a length and only borrowed for the call. It carries the import paths, bindings, stack depth, entrypoint and the native functions to register (name, parameter names and a numeric id each).
- The answer is a status and a buffer Go allocated with `C.malloc`, released by handing it back to `rtk_jsonnet_go_free`. Rust never frees Go's memory and keeps none of Go's pointers.
- Native functions call back into Rust through a function pointer and an opaque context the request comes with. Go cannot call a C function pointer, so trampolines in the cgo preamble do; the pointer is the only way Go reaches Rust, which exports nothing to it. The context is a borrow of the evaluation's native functions, alive for the whole call and never dereferenced by Go.
- go-jsonnet hands a native function manifested arguments, which Go marshals to a JSON array, borrowed for the callback. Rust answers with a status and a buffer it allocated (the JSON result, or the error's message), which Go copies and hands back to Rust's release callback. The release is deferred as soon as the buffer arrives, so it runs on every path, a failed copy or a Go panic included.
- Lengths cross as `size_t` and become a Go `int` only after a check: one that does not fit, or exceeds 1 TiB, is an ordinary error rather than a wrapped length or a panic. NULL is never handed to `slice::from_raw_parts`, and an empty answer is still a buffer to be released. `go/main_test.go` checks this with fabricated lengths over a few bytes, and `tests/glue.rs` runs it with the crate's tests.
- Go decodes the result into the plain values go-jsonnet accepts back (`nil`, `bool`, `float64`, `string`, `[]interface{}`, `map[string]interface{}`).
- **A Rust panic in a native function aborts a release build.** rtk's release profile is `panic = "abort"`, so nothing is caught: Rust prints its ordinary panic message and the process dies of `SIGABRT` from inside Go's call into Rust, with nothing from Go's runtime, exactly as a panic anywhere else in rtk does. Only an unwinding build (`cargo test`, the `releasedebug` profile) catches it, because unwinding into Go's frames would be undefined behaviour; there it becomes the function's error. `tests/runtime.rs` checks the first, and the unit tests the second. A Go panic is recovered at the boundary and reported as an `Error::Internal`. Go's *fatal* errors (running out of memory, a goroutine stack exhausted) cannot be recovered and still end the process.
- Every evaluation builds its own VM, so evaluations on different threads share nothing and there is no lock. A Go function called from C stays on the calling thread until it returns, and go-jsonnet evaluates on that one goroutine, so native functions are called back on the thread that started the evaluation, on its stack.

## Semantics

- **Entrypoints** are evaluated as Tanka's goimpl evaluates them: a file with `EvaluateFile`, a snippet with `EvaluateAnonymousSnippet`. A snippet evaluated with `evaluate_named_snippet` carries the name it was given into go-jsonnet's diagnostics; one evaluated with `evaluate_snippet` is `<anonymous>`, as in the other embedded implementations. `rtk-environments` names every snippet wrapping an entrypoint after the environment's base directory (absolute, the directory holding the entrypoint), which is the `Path` Tanka's `DetectLoader` gives goimpl, so a frame in the snippet reads `<base directory>:line:column` in both. The line and column still differ from tk's, because rtk lays out its wrapper on one line. An unfiltered load evaluates the file directly.
- **Import paths** are given in order of precedence, first wins, as they are to every implementation. go-jsonnet's `FileImporter` searches its `JPaths` *last* first (after the importing file's own directory), so they are handed over reversed, which makes them exactly the slice Tanka builds.
- **`import 'tk'`** is served from memory ahead of the filesystem, with the contents and the `<internal>/tk.libsonnet` location Tanka's importer uses. Its `env` reads the `tanka.dev/environment` external variable.
- **Bindings** (`extVar`, `extCode`, TLA string and code) are applied in the order they were given. go-jsonnet keeps external variables and external code in one namespace, and both kinds of top-level argument in another, so the last binding of a name wins whatever its kind. External code is lazy, so an unread error binding never fires.
- **Max stack** is go-jsonnet's default of 500 unless a positive depth is configured, as Tanka's `MakeRawVM` does.
- **Errors** are go-jsonnet's formatted report, stack trace included, verbatim. A native function's error is go-jsonnet's runtime error with the function's message.
- **Flags**: go-jsonnet takes none. Flags addressed to it are refused; flags addressed to another implementation are ignored.

## Native functions

Tanka's native functions (`helmTemplate`, `kustomizeBuild`, `manifestYamlFromJson`, `manifestJsonFromJson`, `parseYaml`, `parseJson`, `sha256`, `escapeStringRegex`, `regexMatch`, `regexSubst`) are rtk's own Rust plugins, registered with go-jsonnet as `NativeFunction`s exactly as with every other implementation. Arguments arrive fully evaluated, arrays and objects included, by position or by name; arity is go-jsonnet's to check, against the parameter names given it. go-jsonnet has no optional parameters, so `with_native_function` refuses a function that has some.

None are registered when the project's `tkrc.yaml` sets `disableNativeFunctions`, or when the environment asks for a jrsonnet binary (the engine's rule, the same for every embedded implementation).

`rtkMemoize` is never registered: stock tk has no such function, and go-jsonnet forces a native function's arguments before calling it, so the value it exists to avoid computing would be computed anyway. `with_rtk_memoize` refuses.

## Values are eager

go-jsonnet hands back manifested JSON. Every visible field is forced before Rust sees any of it, a hidden field is gone (even with `Hidden::Include`), and `Value::manifest` re-serializes the parsed value rather than returning go-jsonnet's text, so number formatting is `serde_json`'s.

## Tests

With the feature, the library is a build product, so every test runs; none skip. Without it the only test checks that `Implementation::new()` explains how to get go-jsonnet.

```sh
cargo test -p rtk-jsonnet-go --features go-jsonnet
```

On Linux that tests the C archive. To test the shared-library loader the other targets use, on Linux, pass the test-only `rtk_jsonnet_go_test_shared_library` cfg, which `build.rs` and `src/ffi.rs` both read and which switches the build script to `c-shared`, the crate to the `dlopen` loader and `tests/runtime.rs` to its extra checks:

```sh
RUSTFLAGS='--cfg rtk_jsonnet_go_test_shared_library' CARGO_TARGET_DIR=target/shared-library-hook \
  cargo test -p rtk-jsonnet-go --features go-jsonnet
```

It is a hook for developers and CI, not a way to choose a loader: nothing in a release build sets it, and no feature reaches it. A separate target directory keeps it from rebuilding everything the ordinary build compiled. Because `RUSTFLAGS` reaches every crate, the same command with `-p rtk` runs the golden fixtures' go-jsonnet pass through the shared library too.

`cmds/rtk`'s golden fixtures run a second time under go-jsonnet with the feature (`test_all_golden_fixtures_under_go_jsonnet`), except for the fixtures that choose an implementation themselves.
