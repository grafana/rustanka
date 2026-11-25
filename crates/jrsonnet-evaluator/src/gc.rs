#![allow(
	clippy::implicit_hasher,
	reason = "those methods exist exactly because with_capacity is only present for default BuildHasher"
)]

/// Macros to help deal with Gc
use jrsonnet_gcmodule::Trace;
use rustc_hash::{FxBuildHasher, FxHashMap, FxHashSet};

pub trait WithCapacityExt {
	fn new() -> Self;
	fn with_capacity(capacity: usize) -> Self;
}
impl<V> WithCapacityExt for FxHashSet<V> {
	fn with_capacity(capacity: usize) -> Self {
		Self::with_capacity_and_hasher(capacity, FxBuildHasher)
	}

	fn new() -> Self {
		Self::with_hasher(FxBuildHasher)
	}
}
impl<K, V> WithCapacityExt for FxHashMap<K, V> {
	fn with_capacity(capacity: usize) -> Self {
		Self::with_capacity_and_hasher(capacity, FxBuildHasher)
	}

	fn new() -> Self {
		Self::with_hasher(FxBuildHasher)
	}
}

pub fn assert_trace<T: Trace>(_v: &T) {}

#[cfg(feature = "scoped-arena")]
use payload::PayloadAlloc as BucketAlloc;
#[cfg(not(feature = "scoped-arena"))]
type BucketAlloc = allocator_api2::alloc::Global;

macro_rules! eval_collection {
	($name:ident, $raw:ident, [$($t:ident),+], $item:ty) => {
		/// Captures the creating evaluation's allocator, even before it needs buckets.
		#[derive(Clone)]
		pub(crate) struct $name<$($t),+> {
			table: hashbrown::$raw<$($t,)+ FxBuildHasher, BucketAlloc>,
		}
		impl<$($t),+> $name<$($t),+> {
			pub(crate) fn with_capacity(n: usize) -> Self {
				#[cfg(feature = "scoped-arena")]
				let alloc = BucketAlloc::current();
				#[cfg(not(feature = "scoped-arena"))]
				let alloc = BucketAlloc::default();
				Self::with_capacity_in(n, alloc)
			}

			fn with_capacity_in(n: usize, alloc: BucketAlloc) -> Self {
				Self {
					table: hashbrown::$raw::with_capacity_and_hasher_in(n, FxBuildHasher, alloc),
				}
			}
		}
		impl<$($t),+> Default for $name<$($t),+> { fn default() -> Self { Self::with_capacity(0) } }
		impl<$($t),+> std::ops::Deref for $name<$($t),+> {
			type Target = hashbrown::$raw<$($t,)+ FxBuildHasher, BucketAlloc>;
			fn deref(&self) -> &Self::Target { &self.table }
		}
		impl<$($t),+> std::ops::DerefMut for $name<$($t),+> {
			fn deref_mut(&mut self) -> &mut Self::Target {
				&mut self.table
			}
		}
		impl<$($t: std::fmt::Debug),+> std::fmt::Debug for $name<$($t),+> {
			fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { self.table.fmt(f) }
		}
		impl<$($t),+> IntoIterator for $name<$($t),+> {
			type Item = $item;
			type IntoIter = <hashbrown::$raw<$($t,)+ FxBuildHasher, BucketAlloc> as IntoIterator>::IntoIter;
			fn into_iter(self) -> Self::IntoIter { self.table.into_iter() }
		}
		impl<'a, $($t),+> IntoIterator for &'a $name<$($t),+> {
			type IntoIter = <&'a hashbrown::$raw<$($t,)+ FxBuildHasher, BucketAlloc> as IntoIterator>::IntoIter;
			type Item = <Self::IntoIter as Iterator>::Item;
			fn into_iter(self) -> Self::IntoIter { self.table.iter() }
		}
		impl<$($t),+> FromIterator<$item> for $name<$($t),+> where K: Eq + std::hash::Hash {
			fn from_iter<I: IntoIterator<Item=$item>>(iter: I) -> Self {
				let mut out = Self::default();
				out.extend(iter);
				out
			}
		}
	};
}

eval_collection!(EvalMap, HashMap, [K, V], (K, V));
eval_collection!(EvalSet, HashSet, [K], K);

#[cfg(feature = "scoped-arena")]
impl<K, V> EvalMap<K, V> {
	pub(crate) fn new_in(alloc: BucketAlloc) -> Self {
		Self::with_capacity_in(0, alloc)
	}
}

impl<K: Trace, V: Trace> Trace for EvalMap<K, V> {
	fn trace(&self, t: &mut jrsonnet_gcmodule::Tracer) {
		for (k, v) in self {
			k.trace(t);
			v.trace(t);
		}
	}
	fn is_type_tracked() -> bool {
		K::is_type_tracked() || V::is_type_tracked()
	}
}
impl<K: Trace> Trace for EvalSet<K> {
	fn trace(&self, t: &mut jrsonnet_gcmodule::Tracer) {
		for k in self {
			k.trace(t);
		}
	}
	fn is_type_tracked() -> bool {
		K::is_type_tracked()
	}
}
// SAFETY: only entries can contain strong collector edges; the allocator owns raw storage.
unsafe impl<K: jrsonnet_gcmodule::Acyclic, V: jrsonnet_gcmodule::Acyclic> jrsonnet_gcmodule::Acyclic
	for EvalMap<K, V>
{
}
unsafe impl<K: jrsonnet_gcmodule::Acyclic> jrsonnet_gcmodule::Acyclic for EvalSet<K> {}

#[cfg(feature = "scoped-arena")]
pub(crate) mod payload {
	use std::alloc::{AllocError, Allocator, Global, Layout};
	use std::ptr::NonNull;

	use jrsonnet_gcmodule::ArenaAllocator;
	use rtk_arena_allocator::SharedArenaAlloc;

	// Keep the allocator choice in the payload box, not in every evaluator handle.
	#[derive(Clone, Default)]
	pub(crate) struct PayloadAlloc(pub(crate) Option<SharedArenaAlloc>);

	impl PayloadAlloc {
		pub(crate) fn current() -> Self {
			crate::with_lazy_allocator(|alloc| Self(alloc.cloned()))
		}
	}

	// SAFETY: clones preserve the selected allocation domain, including after state exit.
	unsafe impl Allocator for PayloadAlloc {
		fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
			match &self.0 {
				Some(a) => a.allocate(layout),
				None => Global.allocate(layout),
			}
		}

		unsafe fn deallocate(&self, ptr: NonNull<u8>, layout: Layout) {
			// SAFETY: the box supplies its original allocator and matching block/layout.
			unsafe {
				match &self.0 {
					Some(a) => a.deallocate(ptr, layout),
					None => Global.deallocate(ptr, layout),
				}
			}
		}
	}

	#[cfg(test)]
	thread_local! {
		pub(super) static BUCKET_OPS: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
	}

	// hashbrown's stable allocator ABI uses allocator-api2. Forward only the
	// two primitives; the trait defaults implement grow/shrink in their terms.
	unsafe impl allocator_api2::alloc::Allocator for PayloadAlloc {
		fn allocate(
			&self,
			layout: Layout,
		) -> Result<NonNull<[u8]>, allocator_api2::alloc::AllocError> {
			let block =
				Allocator::allocate(self, layout).map_err(|_| allocator_api2::alloc::AllocError)?;
			#[cfg(test)]
			if self.0.is_some() {
				BUCKET_OPS.update(|(a, d)| (a + 1, d));
			}
			Ok(block)
		}
		unsafe fn deallocate(&self, ptr: NonNull<u8>, layout: Layout) {
			#[cfg(test)]
			if self.0.is_some() {
				BUCKET_OPS.update(|(a, d)| (a, d + 1));
			}
			// SAFETY: the caller supplies a live block with its original layout.
			unsafe { Allocator::deallocate(self, ptr, layout) }
		}
	}

	// SAFETY: SharedArenaAlloc manages raw storage and bookkeeping, not the boxed
	// values in that storage or any other collector edges. Global is stateless.
	unsafe impl ArenaAllocator for PayloadAlloc {}
}

#[cfg(all(test, feature = "scoped-arena"))]
mod collection_tests {
	use super::*;

	#[test]
	fn arena_buckets_grow_and_free_after_state_exit() {
		let state = crate::State::default();
		let probe = state.arena_probe().unwrap();
		let guard = state.enter();
		let mut map = EvalMap::with_capacity(1);
		let mut set = EvalSet::default();
		set.insert(0);
		assert_eq!(probe.heap_initialized(), Some(true));
		drop(guard);
		drop(state);
		let (a0, d0) = payload::BUCKET_OPS.get();
		for k in 0..1024 {
			map.insert(k, k);
			set.insert(k);
		}
		let (a1, d1) = payload::BUCKET_OPS.get();
		assert!(a1 >= a0 + 2);
		assert_eq!(a1 - a0, d1 - d0);
		drop(map);
		assert_eq!(probe.heap_initialized(), Some(true));
		drop(set);
		assert_eq!(payload::BUCKET_OPS.get(), (a1, d1 + 2));
		assert_eq!(probe.heap_initialized(), None);
	}

	#[test]
	fn empty_table_retains_its_allocator_but_explicit_global_does_not() {
		let state = crate::State::default();
		let probe = state.arena_probe().unwrap();
		let guard = state.enter();
		let mut empty = EvalSet::default();
		let mut global = EvalMap::new_in(BucketAlloc::default());
		global.insert(1, 2);
		assert_eq!(probe.heap_initialized(), Some(false));
		drop(guard);
		drop(state);
		assert_eq!(probe.heap_initialized(), Some(false));
		empty.insert(42);
		assert_eq!(probe.heap_initialized(), Some(true));
		drop(empty);
		assert_eq!(probe.heap_initialized(), None);
		drop(global);
	}
}
