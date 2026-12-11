//! The boundary with the Go library.
//!
//! The library is built by the build script, embedded in the crate, and opened
//! the first time anything here is called — never before, so a process that
//! does not select go-jsonnet never starts Go's runtime, never gets its threads
//! and never has its signal handlers installed. Once opened it stays open: a Go
//! runtime cannot be unloaded.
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
	use std::path::Path;
	use std::ptr;
	use std::sync::OnceLock;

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

	/// The library the build script made, embedded so that rtk stays one file.
	static LIBRARY: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/librtk_jsonnet_go.so"));

	/// What the library is called while it is being opened, and in
	/// `/proc/self/maps` once it is.
	const NAME: &str = "rtk-jsonnet-go";

	/// Opened at most once per process, by whichever thread gets there first;
	/// the others wait for it. A failure is remembered rather than retried.
	static API: OnceLock<Result<Api, String>> = OnceLock::new();

	/// The library's entry points. The library itself is leaked, so these stay
	/// valid for the rest of the process.
	#[derive(Clone, Copy)]
	struct Api {
		evaluate: Evaluate,
		version: Version,
		free: Free,
	}

	impl Api {
		fn get() -> Result<Self, Error> {
			API.get_or_init(Self::load).clone().map_err(Error::Load)
		}

		fn load() -> Result<Self, String> {
			let library = Self::materialize_and_open()?;
			// Never unloaded: a Go runtime cannot be shut down, and the
			// functions below must outlive every caller.
			let library: &'static libloading::Library = Box::leak(Box::new(library));
			// SAFETY: these are the library's exported functions, declared in
			// `go/main.go` with exactly these signatures.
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
			// SAFETY: opening the library runs its initializers, which start
			// Go's runtime. It is the library this crate built.
			unsafe { Library::open(Some(path), RTLD_NOW | RTLD_LOCAL) }
				.map(Into::into)
				.map_err(|error| format!("opening the go-jsonnet library: {error}"))
		}

		/// Write the library somewhere `dlopen` can read it, and open it.
		///
		/// On Linux that is an anonymous memory file, which leaves nothing on
		/// disk. Failing that (no `/proc`, say), and everywhere else, it is a
		/// private temporary file, unlinked as soon as it is open.
		fn materialize_and_open() -> Result<libloading::Library, String> {
			#[cfg(target_os = "linux")]
			if let Some(library) = Self::open_from_memory() {
				return Ok(library);
			}
			Self::open_from_temporary_file()
		}

		#[cfg(target_os = "linux")]
		fn open_from_memory() -> Option<libloading::Library> {
			use std::ffi::CString;
			use std::fs::File;
			use std::io::Write;
			use std::os::fd::{AsRawFd, FromRawFd};

			let name = CString::new(NAME).expect("no NUL in the name");
			// SAFETY: a valid C string and flags; a non-negative result is a
			// new descriptor that nothing else owns.
			let fd = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
			if fd < 0 {
				return None;
			}
			// SAFETY: just created, and owned from here on.
			let mut file = unsafe { File::from_raw_fd(fd) };
			file.write_all(LIBRARY).ok()?;
			let path = format!("/proc/self/fd/{}", file.as_raw_fd());
			// The mapping keeps the memory file alive once the descriptor closes.
			Self::open(Path::new(&path)).ok()
		}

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

	/// The go-jsonnet version the library was built with. Opens it first.
	pub(crate) fn version() -> Result<String, Error> {
		let api = Api::get()?;
		let mut out = Buffer::empty(api);
		// SAFETY: Go sets `out` to a buffer of its own.
		unsafe { (api.version)(&raw mut out.ptr, &raw mut out.len) };
		Ok(out.text())
	}

	/// Called by Go for a native function. Never unwinds: a panic becomes an
	/// error the Jsonnet sees.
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
			// SAFETY: Go passes `arguments_len` bytes it keeps alive for the call.
			let arguments =
				unsafe { std::slice::from_raw_parts(arguments.cast::<u8>(), arguments_len) };
			natives.call(id, arguments)
		}));
		let (status, bytes) = match result {
			Ok(Ok(json)) => (NATIVE_OK, json),
			Ok(Err(message)) => (NATIVE_ERROR, message.into_bytes()),
			Err(_) => (NATIVE_ERROR, b"native function panicked".to_vec()),
		};
		let bytes = Box::into_raw(bytes.into_boxed_slice());
		// SAFETY: Go passes valid places for the answer.
		unsafe {
			*out = bytes.cast::<c_char>();
			*out_len = bytes.len();
		}
		status
	}

	/// Called by Go once it has copied what [`native_call`] answered.
	unsafe extern "C" fn native_release(_: *mut c_void, buffer: *mut c_char, len: usize) {
		// SAFETY: `buffer` and `len` are a boxed slice `native_call` leaked,
		// handed back exactly once.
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
