# Claude Agent Notes

Project-specific context for AI agents working on rustanka (rtk).

## Agent Behavior

- **Never run git commands** unless explicitly requested by the user
- **Always run `make fmt`** after making changes

## Code Organization

- Prefer private methods when behavior naturally belongs to an existing type. A helper that takes that type as its primary state, mutates it, or consumes it should normally be an inherent method.
- Functions that construct a domain type should generally be private associated constructors on that type.
- Introduce a small private state type when several related values are repeatedly passed together through an operation or recursive traversal.
- Keep free functions for genuinely stateless algorithms, parser primitives, externally prescribed callbacks, command entry points, and transformations without a natural owner.
- Do not use free functions merely as substitutes for private methods.

## Project Overview

rustanka/rtk is a Rust implementation aiming to be a drop-in replacement for [Tanka](https://github.com/grafana/tanka) (tk). The primary goal is **exact output compatibility with Tanka**.

## Upstream jrsonnet Syncs

Use the `merge-upstream-jrsonnet` skill (`.claude/skills/merge-upstream-jrsonnet/`)
for merging in upstream jrsonnet. The last merged upstream commit is recorded in
`rtk/.jrsonnet-upstream-base`; the skill covers staged merging, the rustanka features
that must survive, and the signed-commit linearization the org requires.

## Key Dependencies

### YAML reading and writing

- Use crates.io serde-saphyr for YAML reading; do not use a custom fork
- Tanka-compatible YAML writing belongs to `crates/rtk-yaml`
- Workspace `Cargo.toml` is the source of truth for this dependency
- If adding serde-saphyr to a new crate, use `serde-saphyr.workspace = true`

## YAML Libraries in Tanka

**CRITICAL**: Tanka uses different YAML libraries for different operations:

| Operation | Go Library | Notes |
|-----------|-----------|-------|
| `std.native('manifestYamlFromJson')` | gopkg.in/yaml.v3 | |
| `std.manifestYamlDoc` | go-jsonnet built-in | Custom serializer in [builtins.go](https://github.com/google/go-jsonnet/blob/master/builtins.go) |
| **Manifest export** | gopkg.in/yaml.v2 | Main export output |
| `std.native('helmTemplate')` | gopkg.in/yaml.v3 | |

When implementing YAML serialization in rtk-yaml, **add parameters as needed** to support the different formatting behaviors required by each use case.

## YAML Export Behavior

The rtk export should produce **byte-for-byte identical output** to Tanka where possible. When debugging mismatches, compare against actual Tanka output to identify the difference.

### go-yaml v2 Line Wrapping (for exports)

- go-yaml v2.4.0 has line wrapping behavior controlled by `best_width`
- Line wrapping happens at space characters when `column > best_width`
- The condition also requires `!spaces` (previous char was not a space)
- This affects flow-style quoted scalars in YAML output

## Where Exporting Lives

`rtk export` is a thin wrapper (`cmds/rtk/src/commands/export.rs`) over the
exporter in `crates/rtk-environment` (package `rtk-environments`), which
evaluates through `crates/rtk-jsonnet`. The command translates arguments,
renders failures and picks an exit code; everything else — discovery,
evaluation, manifest processing, filenames, `manifest.json`, writing — belongs
to the crate, and so do the tests for it.

`cmds/rtk` no longer has an exporter, a Jsonnet evaluator or spec types of its
own: `show`, `diff`, `apply`, `prune`, `env` and `validate` all load through
`rtk_environments::Engine`, so a fix to evaluation or manifest processing
reaches every command at once. What is left in the command crate is the
Kubernetes client (`cmds/rtk/src/k8s/`) and the YAML serializer the diff bodies
still use (`cmds/rtk/src/yaml.rs`).

### Where an Environment Lives

`JPath` resolves the **nearest** project root, as Tanka's `FindParentFile`
does — an environment carrying its own `jsonnetfile.json` is its own project.
The one way an outer directory wins is marker precedence: a `tkrc.yaml`
anywhere above beats a `jsonnetfile.json` sitting beside the entrypoint, which
is how Tanka documents per-environment vendoring. There is no `tkrc.yml`.

Exporting then resolves each environment a second time, because tk does:
`parallelLoadEnvironments` keeps only an environment's name and namespace and
reloads it from `Join(FindRoot(namespace), namespace)`. A namespace is relative
to its own project root while `FindRoot` resolves against the working
directory, so the round trip is the identity for ordinary layouts and lands
somewhere else for an environment that vendors for itself inside another
project. `Options::working_directory` names the directory this resolves
against, defaulting to the process working directory; the golden harness sets
it so a staged fixture can be exported without `chdir`.

This is why `rtk show` and `rtk export` can disagree about a nested project,
and tk disagrees with itself in the same way and for the same reason. The
`nested_project_root_env` fixture pins it.

Where the re-resolution lands somewhere that declares no matching environment,
tk fails the whole export; rtk keeps the environment discovery actually found.
Reproducing that failure would mean aborting an export over a layout rtk can
resolve perfectly well, so this one is a deliberate divergence.

### Finding Environments

Discovery answers two different questions, and `Search` says which:

- `Search::Environment` takes the path as the environment, as tk's `Peek`
  does. It is what a non-recursive export and `load_single` want.
- `Search::Tree` walks everything below the path, as tk's `FindFiles` does. It
  is what `--recursive`, `env list` and `diff` want.

tk chooses on the command rather than on what the path turns out to hold, so
rtk does too. The case that tells them apart is a project whose root is an
entrypoint in its own right: walking has to descend past it, or every
environment underneath disappears. tk stopped at the first valid environment
until v0.27.0, and the docstring in `find.go` still says it does.

An entrypoint is imported by its **absolute** path, as tk imports
`jpath.Entrypoint`. A relative name is resolved against the importing file
first, and the generated snippet has no file, so the process working directory
would decide — which quietly loaded the wrong entrypoint for exactly the layout
above.

Naming a file names the entrypoint, whatever it is called, as `jpath.Filename`
does. Walking is the exception and keeps only `main.jsonnet`, because
`FindFiles` does: a custom entrypoint is reachable by naming it and by nothing
else, and naming one recursively finds nothing at all.

### Selecting by Name

`--name` means two different things in tk, chosen by command:

- `--recursive` compares `metadata.name` exactly, so part of a name selects
  nothing rather than everything containing it.
- Everything else loads one environment through a loader. The inline loader
  matches a substring, because `SingleEnvEvalScript` asks `std.member`, and
  prefers a full match among what survives; the static loader ignores the
  filter entirely, a static environment being named after where it lives.

What survives can still be several environments, and that is refused with tk's
own wording. tk never compares the name against a filesystem path.

A recursive export that matches nothing is not an error: `--name` and
`--selector` are a filter over what was walked, and tk exports what survived
and exits zero. Asking for one environment and not finding it still fails.

### What an Environment Can Read About Itself

`std.extVar('tanka.dev/environment')` is bound for every command that
evaluates, `eval` included — tk's `StaticLoader.Eval` hands the environment over
exactly as its `Load` does, so `eval` and `export` evaluate the same program.
Which environment is offered is decided the way tk's `DetectLoader` decides it,
on whether a `spec.json` sits beside the entrypoint and not on what evaluating
it turns out to declare, so the spec is read straight from the file and nothing
is evaluated twice.

An inline environment cannot be handed its own spec, since evaluating it is how
the spec becomes known. tk binds the variable to an `error` explaining that,
which costs nothing until something reads it, and rtk binds the same one.

`resourceDefaults` and `expectVersions` are always serialized. Go declares them
as plain structs rather than pointers, so `encoding/json` marshals them whatever
they hold and an absent one appears as `{}` — in the extVar, in `env list
--json` and in a written `spec.json` alike. Deserialization still treats them as
optional.

### Target Filtering

`-t/--target` expressions are compiled once, by
`rtk_environments::export::Targets`, and answer two different questions with the
same rule: which of an environment's own manifests to act on, and — when
pruning — which of the cluster's resources count as orphans. The second lives
with the Kubernetes client, which is why `Targets` is public; tk has one
`process.Filter` and so does rtk.

`Targets::kind_hints` lets prune leave whole resource types unasked for, but
only when every positive target names a kind outright. A pattern, or a
negative-only filter, withholds the answer: narrowing on a guess would hide
resources that should have been pruned.

### What Counts as a Manifest

Extraction mirrors tk's `walkJSON`. Anything carrying an `apiVersion` and a
`kind` — both present, both strings, both non-empty — is a manifest and is taken
whole. Anything else is a container to walk into, and **reaching a value that
cannot be walked fails the export**, as tk does: a manifest whose `kind` was
misspelled would otherwise leave the export in silence, which is what rtk used
to do while exiting zero.

Three details are load-bearing and each is pinned by a test:

- Fields are walked in **sorted** order, because which failure gets reported
  depends on it. `{metadata: …, data: …}` blames `.data`.
- A `null` field is skipped rather than treated as unwalkable, or every `if`
  without an `else` in a Tanka library would fail the export.
- `__ksonnet` is dropped before anything is decided, so it neither blocks the
  walk nor reaches the output.

The reported path is the *containing object's*, while the reason is the innermost
enclosing object's — which is why a bad value inside a list reports the list's
parent and the reason of the object above it. Two things are deliberately not
reproduced: tk appends a YAML dump of the offending object, and where nothing
encloses the value at all tk prints its nil error as `%!s(<nil>)`.

A nested `Environment` is refused by `Engine::manifests` and kept by `export`,
which is tk's own split: `Load` filters `(?i)^Environment/.*$` after processing
and refuses, so `show`, `diff` and `apply` reject one, while exporting writes it.

### Creating an Environment

`env add` writes what tk writes, byte for byte. Both files are pinned by tests
because every part of them was wrong once: `spec.json` gets only
`metadata.name` (the namespace is the entrypoint discovery derives, not a stored
field), the namespace tk defaults in `v1alpha1.New()` before any flag applies,
and the trailing newline `writeJSON` appends.

An inline environment is the same marshalled `Environment` passed through
go-jsonnet's formatter, which rewrites JSON's syntax without reflowing it. So
the layout is the JSON's — one member per line, trailing commas, empty objects
inline — and rendering the spec from its own serialization is what keeps its
fields and their order those of `spec.json`. Quoting follows the formatter:
single, switching to double as soon as the text holds a single quote.

Two divergences are deliberate. `tk env set` mutates the spec, prints what it
changed, then tries to reach the cluster and exits 1 **without writing**,
whichever flag was given — so on a machine with no matching context it never
persists anything; rtk writes and exits 0. `tk env add` does the same for
`--server-from-context` and `--context-name`, the only two flags that make it
call `Connect()`. Reproducing either would make the commands useless without a
live cluster. `rtk init` is a stub that exits 1; completing it means vendoring.

### Helm Cache

`--helm-cache` persists successful `helmTemplate` results under each Tanka
project's `target/helm/v1/` directory. Entries are individual CBOR files named
by a SHA-256 digest of the release, render options, complete chart contents and
Helm version. The cache is shared by all environments rooted in that project;
an export spanning several projects uses each project's own target directory.

The engine is shared for the whole of a command, so the in-memory half of the
cache spans every environment it touches: a chart twenty environments share is
rendered once. `diff --list-modified-envs` used to build an engine per
environment and so rendered it twenty times. `--helm-cache` is declared on the
shared Jsonnet arguments rather than on `export`, so a diff or a show reuses a
chart it rendered on a previous run exactly as an export does.

Cache reads and writes are best-effort. Missing, corrupt or incompatible entries
are misses, and write failures never replace a successful Helm render with an
export failure. Writes use temporary files and an atomic persist so parallel rtk
processes cannot expose partial entries. As with the in-memory cache, charts that
deliberately generate random or time-dependent output are frozen by the cache.

**What the key covers, and why so little of the environment.** helm reads a
great deal of it, and almost none can change what `helm template` writes for a
chart already on disk: repository and registry configuration is never consulted
for a local path, a plugin cannot claim `--values=-` or a filesystem chart, and
rtk never passes `--validate`, so no request is made and nothing about kube
transport, authentication or the kubeconfig matters. `PATH` reaches nothing
without an explicit `--post-renderer`.

What is left is the clock and the namespace. `TZ` is read by any chart calling
sprig's `now` or `date`. A namespace the caller names reaches helm as a
client-go override, and an override short-circuits the resolution chain, so in
that case — which is every real caller — nothing else can decide
`.Release.Namespace`. Where none is named, `helm env HELM_NAMESPACE` reports the
same `settings.Namespace()` that rendering asks, so helm answers for itself
rather than rtk reimplementing client-go's precedence.

Entries are also keyed on the build that filled them: `build.rs` supplies the
commit and whether the tree is dirty, because the stored value is the
*post-processed* render and a change here has to invalidate it. A dirty tree
shares one identity, so use `RTK_HELM_DISABLE_MEMOIZATION` while iterating on
that crate. A disk hit logs at debug level, which is the first thing to look at
when a cache appears not to be working.

Only abandoned temporaries are swept, and only once they are old enough to be
nobody's — a concurrent rtk process holds a live one. Entries themselves are
never evicted: they are bounded by how many distinct renders a project has, and
they live under `target`.

Note that the `helm_*` golden fixtures render with whatever helm the CI runner
image provides, so an image bump that changes helm's output breaks them.

### rtkMemoize

`std.native('rtkMemoize')` cannot use the serde-based native-function ABI:
deserializing its second argument would evaluate it even on a cache hit. Each
Jsonnet implementation therefore registers this native manually.

**It exists to cross evaluations.** Jsonnet already memoizes within one — a
thunk is computed once, and an object caches its fields — so a cache scoped to
a single evaluation would do nothing at all. What it saves is work every worker
would otherwise repeat for the environments it exports, which is why the cache
is process-global and outlives the evaluator that filled it.

So a memoized value must not depend on *which* environment computed it.
Anything that varies per environment belongs in the key, the way a caller
already writes `per_cluster-<hash of the labels>`. The worker that misses fully
manifests the value as JSON; every worker then deserializes that same projection.
This makes imports and external variables those of the computing environment.
Hidden fields are rejected because JSON would silently discard them.

There is deliberately no evaluator fingerprint in the key. Environments differ
in their import paths by construction, so a key that accounted for them would
never hit, leaving only what Jsonnet does for free.

The cache coordinates each key with a condition variable, so one worker computes
while concurrent callers wait. Failed and panicking computations remove their
slot and wake waiters to retry. Nothing is evicted: entries are bounded by how
many distinct keys are used, and the process is a short-lived CLI.

## Version Expectations

### Which Tanka rtk answers for

`rtk_masterminds::TANKA_COMPATIBLE_VERSION` names it, `v0.38.0`, spelled the way
tk spells its own — tk builds its version in with `git describe --tags` and
quotes the string verbatim in its messages. rtk answers for the Tanka it
implements rather than for its own version: comparing rtk's `0.5.x` against a
constraint like `>=0.20` would fail every real environment, and the question
`expectVersions.tanka` asks is which Tanka's behaviour is on offer.

It deliberately carries no prerelease. Masterminds treats a prerelease version
as unsatisfying any constraint that did not ask for one, so a `-pre` would fail
nearly everything an environment could write.

### Constraints are Masterminds', not the semver crate's

tk links `github.com/Masterminds/semver` v1.5.0, whose syntax the `semver` crate
does not implement. `rtk-masterminds` is a port, not a translation, because the
differences change answers: a bare `1.2.3` is *equality* there and a caret to the
`semver` crate; `^` is major-only, so `^0.1.2` admits `0.38.0` where the `semver`
crate and npm both stop at `0.2.0`; and `||` and `x` are not syntax the `semver`
crate can parse at all.

It is checked against a table generated by the Go library itself
(`crates/rtk-masterminds/testdata/`, with the generator beside it). That table
caught four divergences a reading of the documentation would have shipped, so
regenerate it rather than trusting the docs if tk ever changes library version.

### Where each expectation is checked

- An environment's `spec.expectVersions.tanka` is checked in
  `processed_manifests`, which is tk's `LoadManifests` boundary: export, show,
  diff, apply and prune reach it, and `eval` and `env list` do not. Both of tk's
  messages are reproduced verbatim. **A dev build of tk skips this check
  entirely**, so verifying parity needs a tk built with
  `-ldflags -X …CurrentVersion=v0.38.0`.
- A project's `tkrc.yaml` is rtk's own; tk only uses the file to mark where a
  project starts and never reads it. Its `expectVersions.tanka` is checked as
  soon as the file is read, so every command that evaluates anything honours it.
- `expectVersions.helm` compares major versions only, and is checked **only when
  a project declared one** — helm has to be run to be asked, and nothing should
  pay for a check it did not ask for.
- `expectVersions.kubectl` and `expectVersions.binaries` are accepted and inert.
  rtk runs no kubectl at all, and the only binaries it executes are helm and
  kustomize.

### Reading tkrc.yaml

Nothing loaded the file until this landed, so all four of its settings were
inert. Reading it activates `disableNativeFunctions`, `maxStackDepth` and
`jsonnetImplementation` as well as the version expectations.

Only `spec` is read, so `apiVersion`, `kind` and `metadata` may be omitted —
deserializing `Rc` directly demanded a `metadata` it has no use for. And
`--max-stack` lost its default of 500: a default was passed on every run and so
always beat the depth a project asked for, which is why `maxStackDepth` could
never take effect. An omitted flag uses the project's depth when configured.
Otherwise, the embedded evaluator defaults to 500 and external interpreters use
their own defaults.

## Performance and Memory

### Benchmarking

`rtk/benchmarks/run-benchmark.py <config> --rtk-binary-path X --rtk-base-binary-path Y`
runs the same comparisons CI does. The jobs validate that rtk's output still
matches tk's, but nothing gates on timing, so a regression lands green.

**Point `TMPDIR` at a real disk.** The fixtures land in a temporary directory,
and on most machines `/tmp` is tmpfs, where `fsync` is a no-op. An export that
had gained a disk flush measured 1.00 locally and 1.37 in CI until `TMPDIR` was
moved onto a real filesystem, where it measured 1.68. Anything touching how
files reach disk is invisible by default.

Compare against a binary built from the commit before the change rather than
against the PR base: the ratio CI prints is against the base, so a regression
introduced mid-branch is diluted by everything else on it.

### The evaluation GC

`Drop for Evaluation` clears the live value and evaluator context before it runs
`collect_thread_cycles()` (`crates/rtk-jsonnet-jrsonnet/src/lib.rs`). Both are
roots: the context owns the evaluator state and its import cache, so collecting
before either has gone traverses the entire evaluated graph without reclaiming
it.

Bulk export is the exception. Its Rayon pool is created for one export and then
destroyed, so those workers collect every other evaluation and their
thread-local object spaces collect anything left at worker exit. Collecting
after every environment consumed 26% of CPU in a representative recursive
export, while waiting until worker exit allowed cyclic garbage to accumulate
and made that export much slower. Single evaluations keep eager collection.

## Testing

### Test Priority

**The tk golden tests are the source of truth.** When fixing issues:

1. **Golden tests (tk output) must pass first** - These represent real Tanka behavior
2. **Never remove test cases** because they're hard to fix - rtk MUST match tk output
3. **Adapt other tests afterwards** - If serde-saphyr or other internal tests conflict with tk behavior, update those tests to match tk's expected behavior

### Golden Tests

- Located in `rtk/tests/golden_envs/`
- Each env has a `golden/` subdirectory with expected output
- Run specific golden tests: `cargo test -p rtk --test golden_fixtures_test`

### Debugging Output Mismatches

Golden fixtures are generated from **tk** (real Tanka), and the test verifies that **rtk** produces identical output.

When investigating rtk vs tk differences:
1. Reproduce the issue in a golden test by adding a test case to `rtk/tests/golden_envs/`
2. Run `make update-golden-fixtures` to regenerate golden files using tk
3. Run `make test` to verify the test fails (showing rtk doesn't match tk)
4. Fix the issue in rtk code (may require serde-saphyr changes)
5. Run `make test` to verify rtk now matches tk output
6. Update any serde-saphyr internal tests that now fail to match the new (correct) behavior

### Running All Tests

```bash
make test
```

## spec.json Configuration

### exportJsonnetImplementation

In tk's `spec.json`, `exportJsonnetImplementation: binary:/usr/local/bin/jrsonnet` configures tk to use jrsonnet for Jsonnet evaluation instead of go-jsonnet. tk still handles manifest exporting.

Rustanka executes a Jsonnet CLI named by `binary:<path>` and reads its
manifested JSON. The CLI choice takes precedence over `spec.jsonnetImplementation`
in `tkrc.yaml`, then the environment's `spec.exportJsonnetImplementation`.
External binaries have access to their own built-ins and receive the project's
import paths, stack limit, external variables, and top-level arguments.

A `binary:` path always runs the named executable, even one ending in
`jrsonnet`. When the embedded evaluator handles an environment requesting
jrsonnet — `exportJsonnetImplementation: jrsonnet`, or a jrsonnet binary that
the CLI or `tkrc.yaml` overrides with the embedded `jrsonnet` — it matches the
binary's formatting:

- `std.manifestYamlDoc` quotes values only when it quotes keys, rather than always
- `std.manifestYamlStream` renders an empty stream as `...` rather than `---`
- floats render as the shortest representation rather than Go's `%.17g`
- **Tanka's native functions are not registered at all**, since the binary being imitated has never heard of them; an environment may probe for them with `std.native('…') != null` and take another path

An environment is recognised as asking for this when the implementation is `jrsonnet`, or a `binary:` path *ending* in `jrsonnet`. It is applied per environment, so one inline environment can ask for it while its neighbour does not. There is no way to ask for the individual formatting choices on their own: an environment either asks for a jrsonnet binary or it does not.

Two golden fixtures depend on all of this: `yaml_output_env_jrsonnet` and
`inline_env_export_impl_mixed`. They name `binary:/usr/local/bin/jrsonnet`,
which rtk runs as named, so the golden tests need that binary installed — and it
has to be this repository's jrsonnet (`cargo build --release -p jrsonnet`), since
that is what the generator gives tk. Upstream's `std.manifestYamlDoc` always
quotes string values and fails `yaml_output_env_jrsonnet`.

### The reference interpreter

`crates/rtk-jsonnet-reference` evaluates with the C++ interpreter's libjsonnet,
opened at runtime through its published C API. It is chosen by, most specific
first: `--jsonnet-implementation c++` (or `reference`), a project's
`tkrc.yaml`, then an environment's `exportJsonnetImplementation: c++`. A
missing library, or any version but `v0.22.0`, fails the command; it never falls
back to jrsonnet. `go` and `go-jsonnet` select go-jsonnet (below), from any of
the same three places.

The C API returns manifested JSON, so the backend is eager: every visible field
is forced, hidden fields are gone, and native functions only ever receive
primitives. That last one is why `helmTemplate` and `kustomizeBuild` cannot work
under it. The crate's README lists the rest.

Import paths are first-wins everywhere in rtk, while libjsonnet searches the
path it was given last first, so the backend hands them over reversed. Getting
this wrong swaps `lib/` and `vendor/` without any error at all.

Its tests skip when the library is unavailable. CI builds `v0.22.0` from source
and sets `RTK_REQUIRE_REFERENCE_JSONNET=1`, which turns a skip into a failure;
set it locally too when working on this backend.

### go-jsonnet

`crates/rtk-jsonnet-go` embeds the interpreter tk itself uses, go-jsonnet
`v0.22.0` (what Tanka v0.38.0 pins), through CGo. Glue in `go/` binds the Go VM
API. How it reaches rtk is decided by the target and by nothing else. On
Linux the build script compiles it into a C archive (`-buildmode=c-archive`)
in `OUT_DIR`, which the crate links statically, so rtk stays one file, a fully
static musl one included. On every other target (macOS, the BSDs, Android,
illumos) it compiles it into a C shared library (`-buildmode=c-shared`), which
the crate embeds and, on first use, writes to a private temporary file,
`dlopen`s and unlinks, as rtk did everywhere before the archive. Both sit
behind one set of function pointers in `src/ffi.rs`, so nothing above it knows
which is in use, and no feature, option or environment variable chooses. It is chosen like the reference
interpreter, most specific first: `--jsonnet-implementation go` (or
`go-jsonnet`), a project's `tkrc.yaml`, then an environment's
`exportJsonnetImplementation`. Unset still means jrsonnet.

**It is behind the `go-jsonnet` feature, off by default**, on `rtk`,
`rtk-environments`, `rtk-jsonnet` and the crate itself. Without it the build
script does nothing — `go` and `objcopy` are never looked for, `make test`
included — and the
crate builds as a stub whose types exist but which refuses to initialize, so
the engine dispatches to it without any `cfg`. Asking for go-jsonnet in such a
build fails and says how to rebuild; like the reference interpreter, it never
falls back to jrsonnet. Building with the feature needs Go with CGo and a C
compiler (and, for Linux, `objcopy`), and fetches the module through the usual
proxy unless it is cached. Linux and the other Unixes are accepted; a
statically linked target off Linux, or a non-Unix one, is refused. x86-64
glibc and static musl are the only targets that have been run.

**The shared-library path has never been run on a non-Linux machine.** On
Linux, `RUSTFLAGS='--cfg rtk_jsonnet_go_test_shared_library'` (with a separate
`CARGO_TARGET_DIR`) makes the build script and the crate take it instead of
the archive, so the crate's tests and the golden go-jsonnet pass run against
it there. That cfg is a test hook for developers and CI, not a way to choose a
loader. For macOS the path has only been type-checked, with the Go build
stubbed out; it needs a macOS CI job that builds with the feature and runs the
crate's tests.

**Go's runtime only starts once go-jsonnet is used**, although its code is
in every binary with the feature. Off Linux that is because the library is
only opened then. On Linux, a Go C archive starts its runtime
from a constructor before `main`, which put Go's threads and signal handlers
into every process and displaced Rust's stack overflow handler, turning every
Rust stack overflow into a bare `SIGSEGV`. So the build script renames that
constructor's section (`.init_array` in the archive's `go.o`) to
`rtk_jsonnet_go_init` with `objcopy`, which nothing runs, and checks the
archive's shape, failing the build if any constructor is left or the renamed
section is not one pointer to `_rt0_<goarch>_linux_lib`. The first
`Implementation::new()` calls that entry itself, found through the linker's
`__start_`/`__stop_` symbols, once per process under a `Once`, handing it an
`argc`/`argv` laid out as the kernel lays them out for `main` (arguments, the
environment as it is then, and an empty auxiliary vector, which makes Go read
`/proc/self/auxv`). Until then there are no Go threads and Rust's own signal
handlers, so a Rust stack overflow still reports `fatal runtime error: stack
overflow`. It still does after Go has started, because Go forwards faults
outside Go code to the handler it found.
`crates/rtk-jsonnet-go/tests/runtime.rs` checks all of this in child
processes, under either loader on Linux.

**This relies on Go runtime internals**, verified against Go 1.26.4 (and the
archive's shape and the entry's contract against 1.27.3): which section and
symbol the constructor is, and what `_rt0_<arch>_lib` and `sysargs` do with
`argc`/`argv`. The shape check catches the first changing, but not the second,
so a Go upgrade means reading those again; the crate's README says where.

Requests cross as one JSON document and results come back in a buffer Go
allocated and Rust hands back to Go's free function. Each evaluation builds its
own VM, so there is no lock. A Go panic is recovered at the boundary; a Go
*fatal* error (out of memory) still takes the process down.

Import paths are reversed on the way in, as for libjsonnet: go-jsonnet's
`FileImporter` searches its `JPaths` last first. Reversed, they are exactly the
slice tk builds. Bindings are applied in the order given, because external
variables and external code share one namespace in go-jsonnet. `import 'tk'`
is served from memory ahead of the filesystem, as Tanka's importer does.

**Tanka's native functions are rtk's own plugins**, registered with go-jsonnet
as `NativeFunction`s that call back into Rust: the request names each one
(name, parameters, id), Go marshals the manifested arguments to JSON and calls
a function pointer through a trampoline in the cgo preamble, and Rust answers
with JSON in a buffer it allocated and Go hands back, on every path, from a
`defer` scheduled on receipt; lengths become a Go `int` only after a check. A
Rust panic in a native function **aborts a release build**: the release profile
is `panic = "abort"`, so Rust prints its panic message and the process dies of
`SIGABRT` from inside the callback, as a panic anywhere in rtk would. Only an
unwinding build catches it (unwinding into Go would be undefined behaviour) and
turns it into the function's error. A Go function called from C stays on the
calling thread, so callbacks run on the thread that started the evaluation. They are dropped
for `disableNativeFunctions` and for an environment asking for a jrsonnet
binary, by the same engine rule as for every embedded implementation; an
explicit `go` over such an environment therefore behaves exactly as an explicit
`c++` does: that implementation's own output, without Tanka's natives.
`rtkMemoize` is never registered: tk has no such function, and go-jsonnet
forces a native's arguments before the call.

The engine keeps the values of go-jsonnet, libjsonnet and external binaries as one `Eager` variant,
remembering only which implementation produced each, and the value, array,
object and serde adapters both implement live in `crates/rtk-jsonnet-eager`.

With the feature, `cmds/rtk`'s golden fixtures run a second time under
go-jsonnet, skipping the ones that choose an implementation themselves. The
crate's README covers the rest, including which targets are untested.

## Common Issues

### Config hash differences in comparisons

When comparing rtk vs tk output, config hash differences (e.g., `mimir-config-exporter-hash`, `envoy-hash`) can generally be ignored. These are derived hashes of other resources (typically ConfigMaps), so they differ only because the underlying ConfigMap content differs.

### An export that finds no environments

Discovery walks with `walkdir`'s `filter_entry`, which skips dotted
directories — including the directory the walk *starts* from. Pointing an export
at `/tmp/.tmpXYZ` (which is what `tempfile` produces) or at any path under a
dotted directory therefore finds nothing at all. tk's own behaviour here is
unconfirmed, so this is left as it is rather than fixed.

Finding nothing is otherwise indistinguishable from exporting an environment
that produces nothing: no output directory is created, no `manifest.json` is
written, the exit code is zero. The command logs a warning; the library does not.

### An export interrupted part way through

A `--recursive` export streams discovery through the worker pool, so that
evaluating one environment overlaps with discovering the next. tk discovers
everything up front instead, in `FindEnvsFromPaths`, and only then writes
anything. So an entrypoint that cannot even be discovered — an inline one whose
Jsonnet fails; a static one is only read, and fails later as itself — lands
differently:

- tk writes nothing at all, having failed before `ExportEnvironments`.
- rtk has already exported the environments discovered before it.

Both exit 1. rtk keeps the streaming and makes the outcome coherent instead:
whatever was written is recorded, so `manifest.json` describes the directory
rather than the export that was meant to happen. Leaving files behind that the
index does not mention is what breaks the *next* export — `fail-on-conflicts`
cannot protect a file it has no owner for, and `replace-envs` will not prune it.

Discovery failing stops the export: nothing after it is evaluated or written,
and those environments are reported as skipped. Which failure is reported is
decided on results put back into discovery order, not by whichever worker
recorded one first.

**The index describes the directory, whatever happened.** Everything that
reached disk is recorded, including what a failed environment wrote before it
failed and what was written before a conflict was found — a conflict is only
detectable once every environment has been exported, so refusing to write the
index then left files owned by nobody. Nothing is pruned on the strength of a
run that did not finish, and only what pruning actually deleted is forgotten.

The index is written in place, with no temporary and no flush. Making it durable
while the manifests it describes go out through a plain `fs::write` would be
theatre — a crash loses the files as readily as their owners, and an index that
survives to describe missing files is worth nothing. It cost a disk flush on
every export, which is 2-3 ms of a 5 ms one.

**How many environments were skipped depends on the run.** It is however many
workers had not yet started when the export was stopped, which is a fact about
scheduling rather than about the environments, so only `successful + skipped` is
fixed for a given input. What is stable is what matters: exactly the
environments that genuinely failed are counted as failures, the first failure in
discovery order is the one reported, and the exit code follows. Relabelling
environments that did export would make the count look steady while
contradicting `manifest.json`.

tk detects two environments writing the same file with a `stat` immediately
before each write, which two workers can both pass: at its default parallelism
it misses the collision rtk catches, and only reports it reliably at
`--parallel 1` or `2`. rtk checks after the fact, so it always finds it.

### Conflicting filenames are reported differently from tk

When two resources want the same file, both tools write what they have so far
and then abort, but they say different things:

- tk: `file '<absolute path>' already exists. Aborting`
- rtk: `file '<name relative to the output dir>' written by multiple environments: '<entrypoint>' and '<entrypoint>'`

rtk names the same entrypoint twice when the two resources come from one
environment, which reads oddly but is accurate. Long-standing in both rtk
exporters, and not something the golden fixtures cover.

### Two versions of serde-saphyr compiling

If you see both local and git versions compiling, ensure all crates use `serde-saphyr.workspace = true` instead of direct git references.
