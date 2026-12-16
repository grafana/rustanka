//! The boundary with the Go library.
//!
//! Go reaches rtk one of two ways, chosen by the target, and everything past
//! `Api` is the same for both:
//!
//! - On Linux, the library is a C archive the build script made, linked
//!   statically, with the constructor that would start Go's runtime before
//!   `main` neutralised. `Api::get` starts the runtime instead.
//! - Everywhere else, the library is a C shared library the build script made,
//!   embedded in the crate, and `Api::get` writes it out and opens it, which
//!   is what starts the runtime.
//!
//! Either way that happens the first time anything here is called — never
//! before, so a process that does not select go-jsonnet never runs Go's
//! runtime, never gets its threads and never has its signal handlers
//! installed. Once started it runs for the rest of the process: a Go runtime
//! cannot be shut down, nor its library unloaded.
//!
//! `--cfg rtk_jsonnet_go_test_shared_library` makes a Linux build take the
//! shared-library path, so that its code can be tested where it can be run.
//! It is a test hook, not a way to choose a loader.
//!
//! A request crosses as one JSON document, borrowed for the length of the call;
//! the answer comes back in a buffer Go allocated, which [`Buffer`] copies and
//! hands back to Go's own free function. A native function's arguments come the
//! other way, borrowed from Go for the call, and its result goes back in a
//! buffer Rust allocated, which Go hands back to [`Natives`]' release callback.
//! Each side frees only what it allocated, and neither keeps the other's
//! pointers after the call that passed them returns.

#[cfg(feature = "go-jsonnet")]
pub(crate) use linked::{evaluate, version};
#[cfg(not(feature = "go-jsonnet"))]
pub(crate) use stub::{evaluate, version};

/// The native functions of one evaluation, as the callback reaches them.
pub(crate) trait Natives {
	/// Call native function `id` with its arguments as a JSON array, returning
	/// its JSON result or the message of the error it raised.
	#[cfg_attr(not(feature = "go-jsonnet"), allow(dead_code))]
	fn call(&self, id: u64, arguments: &[u8]) -> Result<Vec<u8>, String>;
}

#[cfg(feature = "go-jsonnet")]
mod linked {
	use std::ffi::{c_char, c_int, c_void};
	use std::panic::{self, AssertUnwindSafe};
	use std::ptr;

	use super::Natives;
	use crate::Error;

	type NativeCall = unsafe extern "C" fn(
		context: *mut c_void,
		id: u64,
		arguments: *const c_char,
		arguments_len: usize,
		out: *mut *mut c_char,
		out_len: *mut usize,
	) -> c_int;
	type NativeRelease =
		unsafe extern "C" fn(context: *mut c_void, buffer: *mut c_char, len: usize);

	// The library's exports, declared in `go/main.go` with exactly these
	// signatures.
	type Evaluate = unsafe extern "C" fn(
		request: *const c_char,
		request_len: usize,
		call: Option<NativeCall>,
		release: Option<NativeRelease>,
		callback_context: *mut c_void,
		out: *mut *mut c_char,
		out_len: *mut usize,
	) -> c_int;
	type Version = unsafe extern "C" fn(out: *mut *mut c_char, out_len: *mut usize);
	type Free = unsafe extern "C" fn(buffer: *mut c_char);

	// Kept in step with the constants in `go/main.go`.
	const STATUS_OK: c_int = 0;
	const STATUS_EVALUATION: c_int = 1;
	const NATIVE_OK: c_int = 0;
	const NATIVE_ERROR: c_int = 1;

	/// The library's entry points, with Go's runtime started behind them.
	/// They stay valid for the rest of the process.
	#[derive(Clone, Copy)]
	struct Api {
		evaluate: Evaluate,
		version: Version,
		free: Free,
	}

	/// The C archive, linked in, and started by hand.
	#[cfg(all(target_os = "linux", not(rtk_jsonnet_go_test_shared_library)))]
	mod archive {
		use std::ffi::{CString, c_char, c_int, c_void};
		use std::os::unix::ffi::OsStrExt;
		use std::ptr;
		use std::sync::Once;

		use super::{Api, NativeCall, NativeRelease};
		use crate::Error;

		/// Go's library entry point, `_rt0_<goarch>_linux_lib`: the C calling
		/// convention, with `argc` and `argv` where `main` gets them.
		type Start = unsafe extern "C" fn(argc: c_int, argv: *const *const c_char);

		unsafe extern "C" {
			// Declared in `go/main.go`, with exactly these signatures.
			fn rtk_jsonnet_go_evaluate(
				request: *const c_char,
				request_len: usize,
				call: Option<NativeCall>,
				release: Option<NativeRelease>,
				callback_context: *mut c_void,
				out: *mut *mut c_char,
				out_len: *mut usize,
			) -> c_int;
			fn rtk_jsonnet_go_version(out: *mut *mut c_char, out_len: *mut usize);
			fn rtk_jsonnet_go_free(buffer: *mut c_char);

			// The linker defines these around the section the build script
			// renamed Go's constructor section to; their names follow its
			// name. The build script checked that it holds exactly one entry.
			static __start_rtk_jsonnet_go_init: [Start; 0];
			static __stop_rtk_jsonnet_go_init: [Start; 0];
		}

		impl Api {
			/// The linked library, once Go's runtime has been started.
			///
			/// Cannot fail here, but answers as the shared library does,
			/// which can.
			#[allow(clippy::unnecessary_wraps)]
			pub(super) fn get() -> Result<Self, Error> {
				Self::start();
				Ok(Self {
					evaluate: rtk_jsonnet_go_evaluate,
					version: rtk_jsonnet_go_version,
					free: rtk_jsonnet_go_free,
				})
			}

			/// Start Go's runtime, once per process, by whichever thread gets
			/// here first; the others wait for it to have been called.
			///
			/// This does what Go's constructor would have done before `main`.
			/// The entry point (`_rt0_amd64_lib` in Go's `asm_amd64.s`;
			/// `_rt0_arm64_lib` in `asm_arm64.s`, the same) installs Go's
			/// signal handlers on this thread, saving the ones it finds to
			/// forward faults outside Go code to, and starts a thread that
			/// finishes initializing the runtime from the `argc` and `argv` it
			/// was given. Exported functions wait for that to finish
			/// (`_cgo_wait_runtime_init_done` in `runtime/cgo`), and would wait
			/// forever had it never been started, which is why every one of
			/// them is only called after this. Starting twice is fatal to Go
			/// (`randinit twice`), which the `Once` rules out.
			///
			/// What the runtime reads from `argv` (`runtime1.go`'s `goargs` and
			/// `goenvs_unix`, `os_linux.go`'s `sysargs`) is what the kernel
			/// lays out for `main`: `argc` arguments, NULL, the environment,
			/// NULL, then the auxiliary vector. So this hands it that layout,
			/// built from the process's arguments and its environment as they
			/// are now, with an auxiliary vector holding nothing but its
			/// terminator: `sysargs` then reads the real one from
			/// `/proc/self/auxv` itself, which is the path Go takes whenever it
			/// is not given one. Go keeps pointers into all of it (`os.Args`
			/// and `GODEBUG` are not copied), so it is all leaked. There is at
			/// least one argument, which Go's `flag` package depends on.
			fn start() {
				static STARTED: Once = Once::new();
				STARTED.call_once(|| {
					let leak = |bytes: Vec<u8>| -> *const c_char {
						// Arguments and environment strings cannot hold a NUL.
						CString::new(bytes)
							.expect("no NUL in an argument or the environment")
							.into_raw()
							.cast_const()
					};
					let mut argv: Vec<*const c_char> = std::env::args_os()
						.map(|argument| leak(argument.as_bytes().to_vec()))
						.collect();
					if argv.is_empty() {
						argv.push(leak(b"rtk".to_vec()));
					}
					let argc =
						c_int::try_from(argv.len()).expect("fewer arguments than c_int counts");
					argv.push(ptr::null());
					for (name, value) in std::env::vars_os() {
						argv.push(leak([name.as_bytes(), b"=", value.as_bytes()].concat()));
					}
					argv.push(ptr::null());
					// AT_NULL and its value: an auxiliary vector with no entries.
					argv.extend([ptr::null(), ptr::null()]);
					let argv: &'static [*const c_char] = Box::leak(argv.into_boxed_slice());

					// SAFETY: the linker defines both around one section of `Start`
					// pointers, which the build script checked holds exactly one,
					// pointing at Go's library entry point.
					let entries = unsafe {
						let first = (&raw const __start_rtk_jsonnet_go_init).cast::<Start>();
						let end = (&raw const __stop_rtk_jsonnet_go_init).cast::<Start>();
						std::slice::from_raw_parts(first, end.offset_from_unsigned(first))
					};
					let [entry] = entries else {
						panic!("expected one Go entry point, found {}", entries.len());
					};
					// SAFETY: the entry point Go's constructor would have called,
					// called once, with the layout it reads and memory that outlives
					// the process's use of it.
					unsafe { entry(argc, argv.as_ptr()) };
				});
			}
		}
	}

	/// The C shared library, embedded, and opened on first use.
	#[cfg(any(not(target_os = "linux"), rtk_jsonnet_go_test_shared_library))]
	mod shared_library {
		use std::path::Path;
		use std::sync::OnceLock;

		use super::Api;
		use crate::Error;

		/// The library the build script made, embedded so that rtk stays one
		/// file.
		static LIBRARY: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/librtk_jsonnet_go.so"));

		/// What the library is called while it is being opened, and in the
		/// process's mappings once it is.
		const NAME: &str = "rtk-jsonnet-go";

		/// Opened at most once per process, by whichever thread gets there
		/// first; the others wait for it. A failure is remembered rather than
		/// retried.
		static API: OnceLock<Result<Api, String>> = OnceLock::new();

		impl Api {
			/// The opened library, opening it first if nothing has yet.
			pub(super) fn get() -> Result<Self, Error> {
				API.get_or_init(Self::load).clone().map_err(Error::Load)
			}

			fn load() -> Result<Self, String> {
				let library = Self::open_from_temporary_file()?;
				// Never unloaded: a Go runtime cannot be shut down, and the
				// functions below must outlive every caller.
				let library: &'static libloading::Library = Box::leak(Box::new(library));
				// SAFETY: these are the library's exported functions, declared
				// in `go/main.go` with exactly these signatures.
				unsafe {
					Ok(Self {
						evaluate: *Self::symbol(library, b"rtk_jsonnet_go_evaluate\0")?,
						version: *Self::symbol(library, b"rtk_jsonnet_go_version\0")?,
						free: *Self::symbol(library, b"rtk_jsonnet_go_free\0")?,
					})
				}
			}

			/// # Safety
			///
			/// `T` must be the symbol's real type.
			unsafe fn symbol<T>(
				library: &'static libloading::Library,
				name: &[u8],
			) -> Result<libloading::Symbol<'static, T>, String> {
				// SAFETY: upheld by the caller.
				unsafe { library.get(name) }.map_err(|error| {
					format!(
						"the go-jsonnet library has no {}: {error}",
						String::from_utf8_lossy(&name[..name.len() - 1])
					)
				})
			}

			fn open(path: &Path) -> Result<libloading::Library, String> {
				use libloading::os::unix::{Library, RTLD_LOCAL, RTLD_NOW};
				// SAFETY: opening the library runs its initializers, which
				// start Go's runtime. It is the library this crate built.
				unsafe { Library::open(Some(path), RTLD_NOW | RTLD_LOCAL) }
					.map(Into::into)
					.map_err(|error| format!("opening the go-jsonnet library: {error}"))
			}

			/// Write the library to a private temporary file, open it, and
			/// unlink it as soon as it is open.
			fn open_from_temporary_file() -> Result<libloading::Library, String> {
				use std::io::Write;

				let mut file = tempfile::Builder::new()
					.prefix(&format!("{NAME}-"))
					.suffix(".so")
					.tempfile()
					.map_err(|error| format!("writing out the go-jsonnet library: {error}"))?;
				file.write_all(LIBRARY)
					.and_then(|()| file.flush())
					.map_err(|error| format!("writing out the go-jsonnet library: {error}"))?;
				// Dropping the file unlinks it; the mapping outlives the name.
				Self::open(file.path())
			}
		}
	}

	/// A buffer Go allocated, released through Go when dropped.
	struct Buffer {
		api: Api,
		ptr: *mut c_char,
		len: usize,
	}

	impl Buffer {
		fn empty(api: Api) -> Self {
			Self {
				api,
				ptr: ptr::null_mut(),
				len: 0,
			}
		}

		fn text(&self) -> String {
			if self.ptr.is_null() {
				return String::new();
			}
			// SAFETY: Go wrote `len` initialized bytes at `ptr`, which stays
			// allocated until this buffer is dropped.
			let bytes = unsafe { std::slice::from_raw_parts(self.ptr.cast::<u8>(), self.len) };
			String::from_utf8_lossy(bytes).into_owned()
		}
	}

	impl Drop for Buffer {
		fn drop(&mut self) {
			if !self.ptr.is_null() {
				// SAFETY: the pointer came from this library and is freed once.
				unsafe { (self.api.free)(self.ptr) };
			}
		}
	}

	/// Evaluate one request, returning the manifested JSON.
	///
	/// `natives` answers the request's native functions, and is only borrowed:
	/// Go hands it back to [`native_call`] during this call and never after.
	pub(crate) fn evaluate(request: &[u8], natives: &dyn Natives) -> Result<String, Error> {
		let api = Api::get()?;
		let mut out = Buffer::empty(api);
		// A thin pointer to the fat one, which is what crosses as the context.
		let mut natives = natives;
		let context = (&raw mut natives).cast::<c_void>();
		// SAFETY: the request and the context outlive the call and are only
		// read; Go sets `out` to a buffer of its own whatever the status.
		let status = unsafe {
			(api.evaluate)(
				request.as_ptr().cast(),
				request.len(),
				Some(native_call),
				Some(native_release),
				context,
				&raw mut out.ptr,
				&raw mut out.len,
			)
		};
		let text = out.text();
		match status {
			STATUS_OK => Ok(text),
			STATUS_EVALUATION => Err(Error::Evaluation(text)),
			_ => Err(Error::Internal(text)),
		}
	}

	/// The go-jsonnet version the library was built with. Starts Go first.
	pub(crate) fn version() -> Result<String, Error> {
		let api = Api::get()?;
		let mut out = Buffer::empty(api);
		// SAFETY: Go sets `out` to a buffer of its own.
		unsafe { (api.version)(&raw mut out.ptr, &raw mut out.len) };
		Ok(out.text())
	}

	/// Called by Go for a native function.
	///
	/// The catch is for unwinding builds, which is what keeps a panic out of
	/// Go: unwinding into Go's frames would be undefined behaviour, so without
	/// it Rust would abort the process at this function's boundary instead.
	/// Caught, the panic is the function's error, which the Jsonnet sees.
	///
	/// rtk's release profile is `panic = "abort"`, and there nothing is
	/// caught: the panic hook prints Rust's ordinary panic message and the
	/// process aborts, from inside this call, exactly as a panic anywhere
	/// else in rtk would. `tests/runtime.rs` pins what that looks like.
	unsafe extern "C" fn native_call(
		context: *mut c_void,
		id: u64,
		arguments: *const c_char,
		arguments_len: usize,
		out: *mut *mut c_char,
		out_len: *mut usize,
	) -> c_int {
		let result = panic::catch_unwind(AssertUnwindSafe(|| {
			// SAFETY: `context` is the `&dyn Natives` `evaluate` passed, alive
			// for the whole of its call, during which Go makes this one.
			let natives = unsafe { *context.cast::<&dyn Natives>() };
			// Go's empty slice may be NULL, which `from_raw_parts` must never
			// be given, whatever the length.
			if arguments.is_null() {
				return match arguments_len {
					0 => natives.call(id, &[]),
					len => Err(format!("{len} bytes of arguments at NULL")),
				};
			}
			// SAFETY: Go passes `arguments_len` bytes it keeps alive for the
			// call, and a Go slice is never longer than `isize::MAX`.
			let arguments =
				unsafe { std::slice::from_raw_parts(arguments.cast::<u8>(), arguments_len) };
			natives.call(id, arguments)
		}));
		let (status, bytes) = match result {
			Ok(Ok(json)) => (NATIVE_OK, json),
			Ok(Err(message)) => (NATIVE_ERROR, message.into_bytes()),
			Err(_) => (NATIVE_ERROR, b"native function panicked".to_vec()),
		};
		// Never NULL, even when empty, so Go always hands it back to
		// `native_release`.
		let bytes = Box::into_raw(bytes.into_boxed_slice());
		// SAFETY: Go passes valid places for the answer.
		unsafe {
			*out = bytes.cast::<c_char>();
			*out_len = bytes.len();
		}
		status
	}

	/// Called by Go once it is done with what [`native_call`] answered, on
	/// every path, including a copy that failed.
	unsafe extern "C" fn native_release(_: *mut c_void, buffer: *mut c_char, len: usize) {
		// SAFETY: `buffer` and `len` are a boxed slice `native_call` leaked,
		// handed back exactly once with the length it was given.
		drop(unsafe { Box::from_raw(ptr::slice_from_raw_parts_mut(buffer.cast::<u8>(), len)) });
	}
}

/// What a build without the feature has instead: nothing to call.
#[cfg(not(feature = "go-jsonnet"))]
mod stub {
	use super::Natives;
	use crate::Error;

	pub(crate) fn evaluate(_: &[u8], _: &dyn Natives) -> Result<String, Error> {
		Err(Error::Unavailable)
	}

	pub(crate) fn version() -> Result<String, Error> {
		Err(Error::Unavailable)
	}
}
