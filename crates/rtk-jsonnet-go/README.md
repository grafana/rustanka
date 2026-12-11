# go-jsonnet binding

Embeds [go-jsonnet](https://github.com/google/go-jsonnet) `v0.22.0`, the interpreter Tanka v0.38.0 uses, in rtk through CGo. The glue in `go/` is a `package main` that binds go-jsonnet's Go VM API (`jsonnet.MakeVM()` and friends, not upstream's `c-bindings` libjsonnet wrapper). `build.rs` compiles it with `go build -buildmode=c-shared` into `OUT_DIR`, and the crate embeds the result with `include_bytes!`, so rtk stays a single file.

This crate implements `rtk_jsonnet_core::Implementation`, `Evaluator`, `Flag` and `EvaluatorError`. Its values, arrays, objects, arguments and serde adapters are the eager JSON ones in `rtk-jsonnet-eager`, shared with the reference backend.

## The `go-jsonnet` feature

Everything Go is behind the `go-jsonnet` feature, which is off by default here and in every crate that forwards it (`rtk-jsonnet`, `rtk-environments`, `rtk`). Without it the build script returns before looking for Go, so a default build and `cargo test --all` need no Go toolchain, and the crate compiles as a stub: its types exist, but `Implementation::new()` returns `Error::Unavailable`, whose message says how to rebuild. rtk never falls back to jrsonnet when go-jsonnet was asked for.

With the feature, building needs Go (1.24.5 or newer, per `go.mod`) with CGo and a C compiler. The module is built with `-mod=readonly` against the committed `go.mod` and `go.sum`; there is no vendoring, so the first build downloads go-jsonnet through `GOPROXY` unless it is already in the module cache. The build script honours:

- `GO`, the `go` binary to run instead of the one on `PATH`;
- `CC_<target>` and `TARGET_CC`, the C compiler to hand Go when cross-compiling (a native build leaves the choice to Go, which reads `CC` itself).

Cargo's `TARGET` is mapped to `GOOS`/`GOARCH`. Only `x86_64-unknown-linux-gnu` has been built and tested.

**Statically linked targets are refused at build time.** A binary with `crt-static` (every musl target, by default) cannot `dlopen`, so the build script stops with an error saying so rather than produce an rtk whose go-jsonnet can never load. Non-Unix targets are refused the same way: the loader only knows Unix.

## Loading

Nothing of Go is in the process until go-jsonnet is first used. The library is linked into nothing; the first `Implementation::new()` writes it out and opens it:

- on Linux, into an anonymous memory file (`memfd_create`, named `rtk-jsonnet-go`), opened through `/proc/self/fd/<n>`, so nothing touches the disk;
- elsewhere, or if that fails, into a private temporary file that is unlinked as soon as it is open.

It is opened once per process, under a `OnceLock`, so threads racing to be first all get the one library; a failure to open it is remembered rather than retried. It is never unloaded, because a Go runtime cannot be shut down.

Opening it is what starts Go's runtime: its threads, and its signal handlers. A process that only ever evaluates with jrsonnet, the reference interpreter or an external binary has no Go library mapped, no Go threads and Rust's own signal handlers, exactly as without the feature. `tests/runtime.rs` checks each of these in a child process, on Linux:

- before go-jsonnet is used, the library is not in `/proc/self/maps`, the thread count is unchanged and `SIGSEGV`'s handler is Rust's;
- a Rust stack overflow on a small-stack thread reports `fatal runtime error: stack overflow` and aborts (`SIGABRT`), both before go-jsonnet is loaded and after an evaluation has loaded it. Go saves the handler it finds and forwards faults outside Go code to it, so Rust's report survives Go's handlers;
- dozens of evaluations from several threads racing to be first all load the one library.

How Go's handlers interact with a profiler's `SIGPROF` has not been checked.

## The boundary

- A request is one JSON document, passed as a pointer and a length and only borrowed for the call. It carries the import paths, bindings, stack depth, entrypoint and the native functions to register (name, parameter names and a numeric id each).
- The answer is a status and a buffer Go allocated with `C.malloc`, released by handing it back to `rtk_jsonnet_go_free`. Rust never frees Go's memory and keeps none of Go's pointers.
- Native functions call back into Rust through a function pointer and an opaque context the request comes with. Go cannot call a C function pointer, so trampolines in the cgo preamble do; the library is opened at runtime, so that pointer is the only way Go reaches Rust. The context is a borrow of the evaluation's native functions, alive for the whole call and never dereferenced by Go.
- go-jsonnet hands a native function manifested arguments, which Go marshals to a JSON array, borrowed for the callback. Rust answers with a status and a buffer it allocated (the JSON result, or the error's message), which Go copies and hands back to Rust's release callback. Go decodes the result into the plain values go-jsonnet accepts back (`nil`, `bool`, `float64`, `string`, `[]interface{}`, `map[string]interface{}`).
- A Rust panic in a native function is caught before it can reach Go and becomes the function's error. A Go panic is recovered at the boundary and reported as an `Error::Internal`. Go's *fatal* errors (running out of memory, a goroutine stack exhausted) cannot be recovered and still end the process.
- Every evaluation builds its own VM, so evaluations on different threads share nothing and there is no lock. A Go function called from C stays on the calling thread until it returns, and go-jsonnet evaluates on that one goroutine, so native functions are called back on the thread that started the evaluation, on its stack.

## Semantics

- **Entrypoints** are evaluated as Tanka's goimpl evaluates them: a file with `EvaluateFile`, a snippet with `EvaluateAnonymousSnippet`. A snippet is named `<anonymous>` in diagnostics, where Tanka names the environment's path; the evaluator interface does not carry it.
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

`cmds/rtk`'s golden fixtures run a second time under go-jsonnet with the feature (`test_all_golden_fixtures_under_go_jsonnet`), except for the fixtures that choose an implementation themselves.
