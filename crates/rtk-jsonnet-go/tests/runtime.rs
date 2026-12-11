//! What Go's runtime does to the process, and when.
//!
//! The library is only opened when go-jsonnet is first used, so a process that
//! never uses it must look exactly as it would without the feature: no Go
//! library mapped, no Go threads, and Rust's own signal handlers — the ones
//! that turn a stack overflow into `fatal runtime error: stack overflow` rather
//! than a bare `SIGSEGV`. Once Go is loaded, it forwards faults outside Go code
//! to the handler it found, which has to keep that working.
//!
//! Each check runs in a child process of its own, this test binary run again
//! for just that test, because what is being checked is process-wide and the
//! other tests load Go as they please.
#![cfg(all(feature = "go-jsonnet", target_os = "linux"))]

use std::env;
use std::fs;
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, Output};

use rtk_jsonnet_core::{Evaluator as _, Function, Implementation as _};
use rtk_jsonnet_go::{Arguments, Evaluator, EvaluatorError, Implementation, Value};

const CHILD: &str = "RTK_JSONNET_GO_RUNTIME_CHILD";

/// Run `body` in a fresh process: when this is the parent, run this test again
/// as a child and return what it did; when it is the child, run `body`.
fn in_child(test: &str, body: impl FnOnce()) -> Option<Output> {
	if env::var_os(CHILD).is_some() {
		body();
		return None;
	}
	Some(
		Command::new(env::current_exe().unwrap())
			.args([test, "--exact", "--nocapture", "--test-threads=1"])
			.env(CHILD, "1")
			.output()
			.unwrap(),
	)
}

fn stderr(output: &Output) -> String {
	String::from_utf8_lossy(&output.stderr).into_owned()
}

/// The library's mappings: an anonymous memory file named after it, or, where
/// that could not be used, the temporary file it was written to.
fn go_mappings() -> Vec<String> {
	fs::read_to_string("/proc/self/maps")
		.unwrap()
		.lines()
		.filter(|line| {
			line.contains("/memfd:rtk-jsonnet-go")
				|| (line.contains("/rtk-jsonnet-go-") && line.contains(".so"))
		})
		.map(str::to_owned)
		.collect()
}

fn go_is_mapped() -> bool {
	!go_mappings().is_empty()
}

fn threads() -> usize {
	fs::read_dir("/proc/self/task").unwrap().count()
}

/// The handler installed for `signal`, as an address.
fn handler(signal: libc::c_int) -> usize {
	// SAFETY: querying only; a null `act` changes nothing.
	unsafe {
		let mut current: libc::sigaction = std::mem::zeroed();
		assert_eq!(
			libc::sigaction(signal, std::ptr::null(), &raw mut current),
			0
		);
		current.sa_sigaction
	}
}

/// The overflowing thread's whole stack. Small and fixed, so that running out
/// of it is quick and costs nothing whatever the machine's defaults are.
const OVERFLOWING_STACK: usize = 128 * 1024;

/// Recurse until the stack runs out, on a thread of Rust's own with a small
/// stack of its own.
fn overflow_a_rust_stack() -> ! {
	#[allow(unconditional_recursion)]
	fn recurse(depth: u64) -> u64 {
		let frame = std::hint::black_box([depth; 64]);
		recurse(depth + 1) + frame[0]
	}
	std::thread::Builder::new()
		.name("overflowing".into())
		.stack_size(OVERFLOWING_STACK)
		.spawn(|| recurse(0))
		.unwrap()
		.join()
		.unwrap();
	unreachable!("the stack overflowed");
}

/// What a Rust stack overflow looks like when Rust's handler reports it.
fn assert_reported_by_rust(output: &Output) {
	let stderr = stderr(output);
	assert!(
		stderr.contains("thread 'overflowing'")
			&& stderr.contains("has overflowed its stack")
			&& stderr.contains("fatal runtime error: stack overflow"),
		"{stderr}"
	);
	// SIGABRT, which a shell reports as exit status 134. A bare SIGSEGV, 139,
	// is what Rust's handler being displaced looked like.
	assert_eq!(output.status.signal(), Some(libc::SIGABRT), "{stderr}");
}

struct Double;
impl Function<Evaluator> for Double {
	fn argv(&self) -> (usize, Option<usize>) {
		(1, None)
	}
	fn call(&self, _: &Evaluator, arguments: Arguments) -> Result<Value, EvaluatorError> {
		let [value] = <[Value; 1]>::try_from(arguments.into_values()).unwrap();
		Ok(Value::new((value.json().as_f64().unwrap() * 2.0).into()))
	}
}

/// Evaluate something that calls back into Rust, so that every part of the
/// boundary has been used.
fn evaluate_with_go(index: usize) -> serde_json::Value {
	let implementation = Implementation::new().unwrap();
	let mut evaluator = implementation.create_evaluator();
	evaluator.with_native_function("double", Double).unwrap();
	evaluator
		.with_external_variable("index", &index.to_string())
		.unwrap();
	evaluator
		.evaluate_snippet("std.native('double')(std.parseInt(std.extVar('index')))")
		.unwrap()
		.1
		.into_json()
}

#[test]
fn go_is_only_loaded_once_it_is_used() {
	let Some(output) = in_child("go_is_only_loaded_once_it_is_used", || {
		// Whatever the test harness runs on: the main thread, and this
		// test's own when it is not the main thread.
		let before = threads();
		assert!(!go_is_mapped());
		assert_eq!(handler(libc::SIGURG), libc::SIG_DFL);
		let rusts_segv_handler = handler(libc::SIGSEGV);
		assert_ne!(rusts_segv_handler, libc::SIG_DFL, "Rust installed one");

		// Naming the types, building values and asking whether go-jsonnet
		// was built in touch nothing.
		assert!(Implementation::available());
		let _ = Value::new(serde_json::Value::Null);
		assert_eq!(threads(), before);
		assert!(!go_is_mapped());
		assert_eq!(handler(libc::SIGSEGV), rusts_segv_handler);
		assert_eq!(handler(libc::SIGURG), libc::SIG_DFL);

		assert_eq!(evaluate_with_go(21), serde_json::json!(42));
		assert!(go_is_mapped());
		assert!(threads() > before, "Go started its threads");
		assert_ne!(
			handler(libc::SIGSEGV),
			rusts_segv_handler,
			"Go installed its own handler over Rust's"
		);
		println!(
			"loaded: {before} threads before, {} after; mapped as {:?}",
			threads(),
			go_mappings()
				.first()
				.and_then(|line| line.split_whitespace().last())
		);
	}) else {
		return;
	};
	assert!(
		output.status.success() && String::from_utf8_lossy(&output.stdout).contains("loaded"),
		"{}",
		stderr(&output)
	);
}

#[test]
fn a_rust_stack_overflow_is_rusts_to_report_while_go_is_not_loaded() {
	let Some(output) = in_child(
		"a_rust_stack_overflow_is_rusts_to_report_while_go_is_not_loaded",
		|| {
			assert!(!go_is_mapped());
			overflow_a_rust_stack();
		},
	) else {
		return;
	};
	assert_reported_by_rust(&output);
}

/// Go saves the handler it finds and forwards a fault outside Go code to it,
/// so Rust still reports its own stack overflows once Go is running.
#[test]
fn a_rust_stack_overflow_is_rusts_to_report_after_go_is_loaded() {
	let Some(output) = in_child(
		"a_rust_stack_overflow_is_rusts_to_report_after_go_is_loaded",
		|| {
			assert_eq!(evaluate_with_go(1), serde_json::json!(2));
			assert!(go_is_mapped());
			overflow_a_rust_stack();
		},
	) else {
		return;
	};
	assert_reported_by_rust(&output);
}

/// The first use races to open the library; every thread has to get the one
/// library, opened once, and then evaluate as if alone.
#[test]
fn many_threads_can_be_first_to_use_go_at_once() {
	// A few dozen evaluations in all, each calling back into Rust.
	const THREADS: usize = 8;
	const ROUNDS: usize = 6;
	let Some(output) = in_child("many_threads_can_be_first_to_use_go_at_once", || {
		assert!(!go_is_mapped());
		let barrier = std::sync::Arc::new(std::sync::Barrier::new(THREADS));
		let threads: Vec<_> = (0..THREADS)
			.map(|index| {
				let barrier = barrier.clone();
				std::thread::spawn(move || {
					barrier.wait();
					(0..ROUNDS)
						.map(|round| evaluate_with_go(index * 100 + round))
						.collect::<Vec<_>>()
				})
			})
			.collect();
		for (index, thread) in threads.into_iter().enumerate() {
			let expected: Vec<_> = (0..ROUNDS)
				.map(|round| serde_json::json!((index * 100 + round) * 2))
				.collect();
			assert_eq!(thread.join().unwrap(), expected);
		}
		// Every mapping of the library is of the one file, by inode.
		let opened: std::collections::BTreeSet<_> = go_mappings()
			.iter()
			.filter_map(|line| line.split_whitespace().nth(4).map(str::to_owned))
			.collect();
		assert_eq!(opened.len(), 1, "opened once: {opened:?}");
		println!("evaluated");
	}) else {
		return;
	};
	assert!(
		output.status.success() && String::from_utf8_lossy(&output.stdout).contains("evaluated"),
		"{}",
		stderr(&output)
	);
}
