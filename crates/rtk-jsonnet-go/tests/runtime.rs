//! What Go's runtime does to the process, and when.
//!
//! Go is in every test binary here — linked in, or, where go-jsonnet is a
//! shared library, embedded — but its runtime is only started when go-jsonnet
//! is first used, so a process that never uses it must look exactly as it
//! would without the feature: no Go threads, and Rust's own
//! signal handlers — the ones that turn a stack overflow into `fatal runtime
//! error: stack overflow` rather than a bare `SIGSEGV`. Once Go is running, it
//! forwards faults outside Go code to the handler it found, which has to keep
//! that working.
//!
//! Each check runs in a child process of its own, this test binary run again
//! for just that test, because what is being checked is process-wide and the
//! other tests load Go as they please.
//!
//! Linux is the only place these run, and there go-jsonnet is linked
//! statically, unless the `rtk_jsonnet_go_test_shared_library` hook makes it
//! the shared library every other target uses. Every check holds for both;
//! the shared library adds one, that it is only mapped once it is used, and
//! from one file.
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

/// The files the shared library is mapped from, by inode: the temporary file it
/// was written to, unlinked once open.
#[cfg(rtk_jsonnet_go_test_shared_library)]
fn go_library_files() -> std::collections::BTreeSet<String> {
	fs::read_to_string("/proc/self/maps")
		.unwrap()
		.lines()
		.filter(|line| line.contains("/rtk-jsonnet-go-") && line.contains(".so"))
		.filter_map(|line| line.split_whitespace().nth(4).map(str::to_owned))
		.collect()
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

/// The signals Go installs a handler for when it starts as a library: the
/// synchronous ones, `SIGPIPE`, and the one it preempts goroutines with.
const GO_HANDLES: [libc::c_int; 5] = [
	libc::SIGSEGV,
	libc::SIGBUS,
	libc::SIGFPE,
	libc::SIGPIPE,
	libc::SIGURG,
];

/// Whether the process has the handlers any Rust binary has, and no others:
/// Rust's stack overflow handler for `SIGSEGV` and `SIGBUS`, `SIGPIPE`
/// ignored, and the defaults for the rest.
fn has_only_rusts_handlers() -> bool {
	let rusts = handler(libc::SIGSEGV);
	rusts != libc::SIG_DFL
		&& rusts != libc::SIG_IGN
		&& handler(libc::SIGBUS) == rusts
		&& handler(libc::SIGFPE) == libc::SIG_DFL
		&& handler(libc::SIGPIPE) == libc::SIG_IGN
		&& handler(libc::SIGURG) == libc::SIG_DFL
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
fn go_only_starts_once_it_is_used() {
	let Some(output) = in_child("go_only_starts_once_it_is_used", || {
		// Whatever the test harness runs on: the main thread, and this
		// test's own when it is not the main thread.
		let before = threads();
		assert!(has_only_rusts_handlers());
		#[cfg(rtk_jsonnet_go_test_shared_library)]
		assert!(go_library_files().is_empty(), "not mapped before use");
		let rusts_segv_handler = handler(libc::SIGSEGV);

		// Naming the types, building values and asking whether go-jsonnet
		// was built in touch nothing.
		assert!(Implementation::available());
		let _ = Value::new(serde_json::Value::Null);
		assert_eq!(threads(), before);
		assert!(has_only_rusts_handlers());
		assert_eq!(handler(libc::SIGSEGV), rusts_segv_handler);
		#[cfg(rtk_jsonnet_go_test_shared_library)]
		assert!(go_library_files().is_empty(), "not mapped by naming types");

		assert_eq!(evaluate_with_go(21), serde_json::json!(42));
		#[cfg(rtk_jsonnet_go_test_shared_library)]
		assert_eq!(go_library_files().len(), 1, "mapped once used");
		assert!(threads() > before, "Go started its threads");
		let gos = handler(libc::SIGSEGV);
		assert_ne!(gos, rusts_segv_handler, "Go installed its own handler");
		for signal in GO_HANDLES {
			assert_eq!(handler(signal), gos, "Go's handler for signal {signal}");
		}
		println!("started: {before} threads before, {} after", threads());
	}) else {
		return;
	};
	assert!(
		output.status.success() && String::from_utf8_lossy(&output.stdout).contains("started"),
		"{}",
		stderr(&output)
	);
}

/// Go's runtime was never started, so nothing of it may be in the way at exit
/// either.
#[test]
fn a_process_that_never_uses_go_exits_as_it_would_without_it() {
	let Some(output) = in_child(
		"a_process_that_never_uses_go_exits_as_it_would_without_it",
		|| {
			assert!(has_only_rusts_handlers());
			#[cfg(rtk_jsonnet_go_test_shared_library)]
			assert!(go_library_files().is_empty());
			println!("unused");
		},
	) else {
		return;
	};
	assert!(
		output.status.success() && String::from_utf8_lossy(&output.stdout).contains("unused"),
		"{}",
		stderr(&output)
	);
	assert!(
		!stderr(&output).contains("goroutine"),
		"{}",
		stderr(&output)
	);
}

#[test]
fn a_rust_stack_overflow_is_rusts_to_report_before_go_starts() {
	let Some(output) = in_child(
		"a_rust_stack_overflow_is_rusts_to_report_before_go_starts",
		|| {
			assert!(has_only_rusts_handlers());
			#[cfg(rtk_jsonnet_go_test_shared_library)]
			assert!(go_library_files().is_empty());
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
fn a_rust_stack_overflow_is_rusts_to_report_after_go_starts() {
	let Some(output) = in_child(
		"a_rust_stack_overflow_is_rusts_to_report_after_go_starts",
		|| {
			assert_eq!(evaluate_with_go(1), serde_json::json!(2));
			assert!(!has_only_rusts_handlers(), "Go is running");
			#[cfg(rtk_jsonnet_go_test_shared_library)]
			assert_eq!(go_library_files().len(), 1);
			overflow_a_rust_stack();
		},
	) else {
		return;
	};
	assert_reported_by_rust(&output);
}

struct Boom;
impl Function<Evaluator> for Boom {
	fn argv(&self) -> (usize, Option<usize>) {
		(0, None)
	}
	fn call(&self, _: &Evaluator, _: Arguments) -> Result<Value, EvaluatorError> {
		panic!("the native function gave up")
	}
}

/// rtk's release profile is `panic = "abort"`, under which a panic in a
/// native function is not caught: it ends the process from inside Go's call
/// back into Rust, as a panic anywhere else in rtk would.
///
/// Tests cannot be built to abort, so the child does what `panic = "abort"`
/// does — runs the panic hook, then `abort()` — from the hook itself, before
/// any unwinding could reach the catch. A binary built with `panic = "abort"`
/// was checked by hand to behave exactly so: the same message, then SIGABRT,
/// with nothing from Go's runtime and no hang.
#[test]
fn under_panic_abort_a_native_function_that_panics_aborts_the_process() {
	let Some(output) = in_child(
		"under_panic_abort_a_native_function_that_panics_aborts_the_process",
		|| {
			let report = std::panic::take_hook();
			std::panic::set_hook(Box::new(move |info| {
				report(info);
				std::process::abort();
			}));
			let implementation = Implementation::new().unwrap();
			let mut evaluator = implementation.create_evaluator();
			evaluator.with_native_function("boom", Boom).unwrap();
			let result = evaluator.evaluate_snippet("std.native('boom')()");
			println!("returned: {:?}", result.map(|_| ()));
		},
	) else {
		return;
	};
	let stderr = stderr(&output);
	assert!(
		stderr.contains("panicked at") && stderr.contains("the native function gave up"),
		"{stderr}"
	);
	assert!(!stderr.contains("goroutine"), "Go reported it: {stderr}");
	assert!(
		!String::from_utf8_lossy(&output.stdout).contains("returned"),
		"the evaluation returned: {stderr}"
	);
	assert_eq!(output.status.signal(), Some(libc::SIGABRT), "{stderr}");
}

/// The first use races to start Go's runtime. Every thread has to find it
/// started once, and then evaluate as if alone. A second start would be fatal
/// to Go (`fatal error: randinit twice`), so every evaluation succeeding and
/// the process exiting cleanly is what shows it started exactly once — and
/// from a thread that is not the main one, as rtk's workers are. Where
/// go-jsonnet is a shared library, it must also have been opened once.
#[test]
fn many_threads_can_be_first_to_use_go_at_once() {
	// A few dozen evaluations in all, each calling back into Rust.
	const THREADS: usize = 8;
	const ROUNDS: usize = 6;
	let Some(output) = in_child("many_threads_can_be_first_to_use_go_at_once", || {
		assert!(has_only_rusts_handlers());
		#[cfg(rtk_jsonnet_go_test_shared_library)]
		assert!(go_library_files().is_empty());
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
		// Every mapping of the library is of the one file: opened once.
		#[cfg(rtk_jsonnet_go_test_shared_library)]
		assert_eq!(go_library_files().len(), 1, "opened once");
		println!("evaluated");
	}) else {
		return;
	};
	assert!(
		output.status.success() && String::from_utf8_lossy(&output.stdout).contains("evaluated"),
		"{}",
		stderr(&output)
	);
	assert!(
		!stderr(&output).contains("fatal error"),
		"{}",
		stderr(&output)
	);
}
