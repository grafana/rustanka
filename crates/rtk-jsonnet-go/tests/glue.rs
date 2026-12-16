//! The Go glue's own tests, in `go/main_test.go`: what crosses the boundary is
//! checked there with fabricated lengths and small Go buffers, which no
//! evaluation can reach from this side.
//!
//! Only with the feature, which already needs the Go toolchain this runs.
#![cfg(feature = "go-jsonnet")]

use std::env;
use std::path::Path;
use std::process::Command;

#[test]
fn the_go_glue_passes_its_own_tests() {
	let go = env::var_os("GO").unwrap_or_else(|| "go".into());
	let output = Command::new(&go)
		.current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("go"))
		.args(["test", "-mod=readonly", "-count=1", "."])
		.env("CGO_ENABLED", "1")
		.output()
		.unwrap_or_else(|error| panic!("running {}: {error}", go.to_string_lossy()));
	assert!(
		output.status.success(),
		"go test failed ({}):\n{}{}",
		output.status,
		String::from_utf8_lossy(&output.stdout),
		String::from_utf8_lossy(&output.stderr)
	);
}
