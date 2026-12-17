<p align="center">
  <img
    width="200"
    src="./docs/rustanka.svg"
    alt="Rustanka Logo"
  />
</p>

# Rustanka

<img
  src="https://raw.githubusercontent.com/grafana/tanka/main/docs/img/example.png"
  width="50%"
  align="right"
/>

**The clean, concise and super flexible alternative to YAML for your
[Kubernetes](https://k8s.io) cluster — now in Rust, and faster than ever before 🚀**

Rustanka (`rtk`) is a drop-in replacement for [Tanka](https://github.com/grafana/tanka)
(`tk`). It has replaced Tanka in production at Grafana Labs.

- **✨ Clean**: The
  [Jsonnet language](https://jsonnet.org) expresses your apps more obviously than YAML ever did.
- **🏗️ Reusable**: Build libraries, import them anytime and even share them on GitHub!
- **📌 Concise**: Using the Kubernetes library and abstraction, you will
  never see boilerplate again!
- **🎯 Confidence**: Stop guessing and use `rtk diff` to see what exactly will happen.
- **🔭 Helm**: Vendor in, modify, and export [Helm charts reproducibly](https://tanka.dev/helm#helm-support).

## Installation

### Homebrew (macOS)

Once the [Grafana tap formula](https://github.com/grafana/homebrew-grafana/pull/258)
is published, install it with:

```sh
brew install grafana/grafana/rustanka
rtk --version
```

### Prebuilt binaries and Linux packages

Download a binary or `.deb`/`.rpm` package from the [latest GitHub release](https://github.com/grafana/rustanka/releases/latest)
(`amd64` for x86-64, `arm64` for AArch64):

- **macOS:** `rustanka-darwin-<arch>`
- **Linux (glibc):** `rustanka-linux-<arch>` (requires glibc 2.36 or newer; check with `ldd --version`)
- **Linux (static musl):** `rustanka-linux-musl-<arch>` (statically linked, portable across Linux distributions)
- **Linux packages:** `.deb` and `.rpm` packages install `rtk` and `rtk-jrsonnet` (portable musl builds and glibc builds for recent Debian, Ubuntu, and Fedora releases)

For a standalone binary, install it as `rtk` in a directory on your `PATH`. For example,
on Linux x86-64 with `$HOME/.local/bin` on your `PATH`:

```sh
mkdir -p "$HOME/.local/bin"
install -m 755 rustanka-linux-amd64 "$HOME/.local/bin/rtk"
rtk --version
```

## Jsonnet tests

Run assertion files and jsonnetunit suites with one command:

```sh
rtk test -r .
rtk test -r . -p 4 -J vendor -J lib
rtk test path/to/example_test.jsonnet
```

Directory searches select `*_test.jsonnet` and `*_test.libsonnet`, skipping
hidden directories, `vendor`, and `target`. Explicit file paths can have any name.
Tests inside a Tanka project use its usual import paths; `-J` paths take precedence.
`-p` / `--parallel` sets the evaluation worker count (defaults to available CPUs).
Each file is fully evaluated; evaluation errors and `allTestsPassed: false` fail
the run. Other results pass, including plain assertion files. All selected files run, and any failure exits 1.
An empty selection exits 0.

## Performance vs Tanka

### CPU profiles

Use the `rustanka-symbolicated` release binary or Docker image for readable
profiles. `rustanka` is the smaller, stripped build. Both use release optimizations;
`rustanka-symbolicated` retains debug information and function symbols.
Build it locally with `cargo build --profile symbolicated -p rtk`.

Set `PYROSCOPE_URL` to send CPU profiles from `rtk` to Pyroscope. Profiling is
disabled when the variable is unset. `PYROSCOPE_ENABLED=false` disables profiling
even when the URL and credentials are inherited; `PYROSCOPE_ENABLED=true` requires
a URL. Leaving `PYROSCOPE_ENABLED` unset keeps the URL-based opt-in.
For Grafana Cloud Profiles, also set
`PYROSCOPE_BASIC_AUTH_USER` and `PYROSCOPE_BASIC_AUTH_PASSWORD` to the Profiles
user ID and an access policy token. The application name is `rtk`, and the
sampling rate is 100 Hz. The profiler sends its final samples when the command
finishes, including commands shorter than the regular upload interval.

```sh
PYROSCOPE_URL=http://localhost:4040 rtk show path/to/environment
```

`rtk` vs `tk` on Grafana Labs' CI benchmarks ([sample run](https://github.com/grafana/rustanka/pull/38)).
Faster in every case, up to:

| Command | Up to | Notes |
| --- | --- | --- |
| `eval` | 41× faster | Uses jrsonnet directly, which is much faster than go-jsonnet |
| `export` (full) | 25× faster | |
| `export` (replace) | 32× faster | |
| `diff` | 51× faster | kubectl operations have been replaced with native Kubernetes API calls |
| `tool importers` | 8× faster | |

## Feature compatibility with Tanka

Status is relative to [Tanka](https://github.com/grafana/tanka) (`tk`). ✅ implemented,
❌ not implemented (including CLI stubs that exit with `not implemented`), ➖ not applicable.

### Workflow commands

| Feature | `tk` | `rtk` | Notes |
| --- | --- | --- | --- |
| `apply` | ✅ | ✅ | |
| `show` | ✅ | ✅ | |
| `diff` | ✅ | ✅ | |
| `prune` | ✅ | ✅ | |
| `export` | ✅ | ✅ | |
| `eval` | ✅ | ✅ | |
| `lint` | ✅ | ✅ | `rtk lint` uses jrsonnet-lint (`--fix`, `--disable-checks`) |
| `env add` / `list` / `remove` / `set` | ✅ | ✅ | |
| `delete` | ✅ | ✅ | |
| `status` | ✅ | ✅ | |
| `fmt` | ✅ | ✅ | Byte-for-byte go-jsonnet v0.22.0 output; `--quirks`/`spec.fmt.quirks` keeps jrsonnet syntax |
| `init` | ✅ | ✅ | |
| `complete` | ✅ | ✅ | |

### Tools

| Feature | `tk` | `rtk` | Notes |
| --- | --- | --- | --- |
| `tool imports` | ✅ | ✅ | |
| `tool imports --check` | ✅ | ✅ | |
| `tool importers` | ✅ | ✅ | |
| `tool charts` (`init`, `add`, `add-repo`, `vendor`, `config`, `version-check`) | ✅ | ✅ | |
| `tool jpath` | ✅ | ✅ | |
| `tool importers-count` | ✅ | ✅ | |

### Jsonnet natives and related features

| Feature | `tk` | `rtk` | Notes |
| --- | --- | --- | --- |
| Helm templating (`std.native('helmTemplate')`) | ✅ | ✅ | |
| Helm chart vendoring (`tool charts`) | ✅ | ✅ | |
| Kustomize (`std.native('kustomizeBuild')`) | ✅ | ✅ | |
| `--jsonnet-implementation` | ✅ | ✅ | Supports `binary:<path>`, `jrsonnet`, and `c++` (alias `reference`). `go` leaves the choice to project configuration. |
| `spec.exportJsonnetImplementation` | ✅ | ✅ | Sets the interpreter for an environment. |
| jsonnet-bundler (`jb`) | ➖ | ➖ | External tool. Planned as `rtk bundler`: [#27](https://github.com/grafana/rustanka/issues/27) |

### External Jsonnet interpreters

Use `rtk eval --jsonnet-implementation binary:jsonnet <path>` to find
`jsonnet` on `PATH`, or pass a path to the executable after `binary:`.
You can also set `spec.jsonnetImplementation` in `tkrc.yaml` for a
project or `spec.exportJsonnetImplementation` for an environment. The CLI
choice takes precedence over the project choice, which takes precedence over
the environment choice. External interpreters use the Jsonnet CLI and return
JSON. Tanka's native functions are unavailable in those subprocesses.

Use the `type` and `flags` form to pass extra options to the selected executable.

```yaml
spec:
  jsonnetImplementation:
    type: binary:jsonnet
    flags:
      max-trace: "10"
```

A bare key such as `max-trace` becomes `--max-trace`. Keys that already start
with a dash are passed as written. A nonempty string value becomes one argument
after its flag. Use an empty string for a switch that takes no value. The
executable uses its own stack limit unless `--max-stack` or `maxStackDepth`
sets one.

### Rustanka-only / planned

| Feature | `tk` | `rtk` | Notes |
| --- | --- | --- | --- |
| `validate` | ❌ | ✅ | Policy checks against exported manifests |
| `helm` | ❌ | ❌ | Helm-like CLI wrapper. Tracking: [#26](https://github.com/grafana/rustanka/issues/26) |
| `bundler` | ❌ | ❌ | Built-in replacement for `jb`. Tracking: [#27](https://github.com/grafana/rustanka/issues/27) |
