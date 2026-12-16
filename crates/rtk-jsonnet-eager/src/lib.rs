//! Eager, JSON-backed values for foreign Jsonnet implementations.
//!
//! An interpreter reached through a C ABI — the reference C++ one through
//! libjsonnet, go-jsonnet through CGo — hands back manifested JSON text rather
//! than live values. Everything visible has been forced by then and hidden
//! fields are gone, so all that is left to represent is the JSON itself. This
//! crate is that representation, implementing the value, array, object,
//! argument and serde interfaces of `rtk_jsonnet_core` once for every such
//! backend.
//!
//! The core interfaces tie a value type to exactly one evaluator, so the types
//! here are generic over a [`Backend`] that names it. Each backend also brings
//! its own [`TransferSlot`], which is what keeps a [`RawValue`] captured from
//! one backend from being taken by another.
//!
//! [`RawValue`]: rtk_jsonnet_core::RawValue

use std::fmt;
use std::marker::PhantomData;
use std::thread::LocalKey;

use rtk_jsonnet_core as core;
use rtk_jsonnet_core::{Hidden, ParkGuard, TransferSlot};
use serde::de;
use serde_json::Value as Json;

mod serde_impl;

pub use crate::serde_impl::{ValueDeserializer, ValueSerializer};

/// Parse manifested JSON with the same depth bound on outputs and native arguments.
pub fn parse_json<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, serde_json::Error> {
	serde_json::from_slice(bytes).map_err(|error| {
		// serde_json exposes the recursion error only through its Display implementation.
		if error
			.to_string()
			.starts_with("recursion limit exceeded at line ")
		{
			serde::de::Error::custom(format_args!(
				"JSON nesting limit of 128 reached at line {} column {}",
				error.line(),
				error.column()
			))
		} else {
			error
		}
	})
}

/// Append `json`'s text to `buffer`, the way every eager value manifests.
///
/// This is the parsed value serialized again, not the interpreter's original
/// text: field order is kept, but numbers are written the way `serde_json`
/// writes them.
pub fn manifest_into(json: &Json, buffer: &mut String) -> Result<(), serde_json::Error> {
	buffer.push_str(&serde_json::to_string(json)?);
	Ok(())
}

/// A Jsonnet implementation whose values are eager JSON.
///
/// Implemented by a marker type in each backend crate. It exists only to name
/// the evaluator and error type the generic values belong to.
pub trait Backend: 'static + Sized {
	type Evaluator: core::Evaluator<Value = Value<Self>, Arguments = Arguments<Self>, Error = Self::Error>;

	type Error: core::EvaluatorError<Evaluator = Self::Evaluator>
		+ de::Error
		+ From<serde_json::Error>;

	/// This backend's own hand-off slot for raw values.
	///
	/// Declared with `thread_local!` in the backend crate, one per backend.
	fn transfer() -> &'static LocalKey<TransferSlot<Value<Self>>>;
}

/// An evaluated, fully manifested value.
pub struct Value<B>(Json, PhantomData<fn() -> B>);

impl<B> Value<B> {
	pub fn new(json: Json) -> Self {
		Self(json, PhantomData)
	}

	pub fn json(&self) -> &Json {
		&self.0
	}

	pub fn into_json(self) -> Json {
		self.0
	}
}

impl<B> Clone for Value<B> {
	fn clone(&self) -> Self {
		Self::new(self.0.clone())
	}
}

impl<B> Default for Value<B> {
	fn default() -> Self {
		Self::new(Json::Null)
	}
}

impl<B> fmt::Debug for Value<B> {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		self.0.fmt(formatter)
	}
}

impl<B> From<Json> for Value<B> {
	fn from(json: Json) -> Self {
		Self::new(json)
	}
}

impl<B> serde::Serialize for Value<B> {
	fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		self.0.serialize(serializer)
	}
}

impl<'de, B> serde::Deserialize<'de> for Value<B> {
	fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
		Json::deserialize(deserializer).map(Self::new)
	}
}

impl<B: Backend> core::Value for Value<B> {
	type Evaluator = B::Evaluator;
	type Deserializer = ValueDeserializer<B>;
	type Serializer = ValueSerializer<B>;
	type Array = Array<B>;
	type Object = Object<B>;
	type Str = String;

	fn into_array(self) -> Result<Array<B>, Self> {
		match self.0 {
			Json::Array(values) => Ok(Array::new(values)),
			value => Err(Self::new(value)),
		}
	}
	fn into_object(self) -> Result<Object<B>, Self> {
		match self.0 {
			Json::Object(fields) => Ok(Object::new(fields)),
			value => Err(Self::new(value)),
		}
	}
	fn as_array(&self) -> Option<Array<B>> {
		self.0.as_array().cloned().map(Array::new)
	}
	fn as_object(&self) -> Option<Object<B>> {
		self.0.as_object().cloned().map(Object::new)
	}
	fn as_str(&self) -> Option<String> {
		self.0.as_str().map(str::to_owned)
	}
	fn as_number(&self) -> Option<f64> {
		self.0.as_f64()
	}
	fn as_bool(&self) -> Option<bool> {
		self.0.as_bool()
	}
	fn is_null(&self) -> bool {
		self.0.is_null()
	}
	/// See [`manifest_into`](crate::manifest_into).
	fn manifest_into(&self, buffer: &mut String) -> Result<(), B::Error> {
		Ok(manifest_into(&self.0, buffer)?)
	}
	fn park(self) -> ParkGuard<Self> {
		B::transfer().with(|slot| slot.park(self));
		ParkGuard::new()
	}
	fn take_parked() -> Option<Self> {
		B::transfer().with(TransferSlot::take)
	}
}

pub struct Array<B>(Vec<Json>, PhantomData<fn() -> B>);

impl<B> Array<B> {
	pub fn new(values: Vec<Json>) -> Self {
		Self(values, PhantomData)
	}

	pub fn into_json(self) -> Vec<Json> {
		self.0
	}
}

impl<B> Clone for Array<B> {
	fn clone(&self) -> Self {
		Self::new(self.0.clone())
	}
}

impl<B> fmt::Debug for Array<B> {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		self.0.fmt(formatter)
	}
}

impl<B> From<Array<B>> for Value<B> {
	fn from(array: Array<B>) -> Self {
		Self::new(Json::Array(array.0))
	}
}

impl<B: Backend> core::Array for Array<B> {
	type Evaluator = B::Evaluator;
	type Value = Value<B>;
	type Iter<'a> =
		std::iter::Map<std::slice::Iter<'a, Json>, fn(&Json) -> Result<Value<B>, B::Error>>;

	fn len(&self) -> usize {
		self.0.len()
	}
	fn get(&self, index: usize) -> Result<Option<Value<B>>, B::Error> {
		Ok(self.0.get(index).cloned().map(Value::new))
	}
	fn iter(&self) -> Self::Iter<'_> {
		self.0.iter().map(|value| Ok(Value::new(value.clone())))
	}
}

pub struct Object<B>(serde_json::Map<String, Json>, PhantomData<fn() -> B>);

impl<B> Object<B> {
	pub fn new(fields: serde_json::Map<String, Json>) -> Self {
		Self(fields, PhantomData)
	}

	pub fn into_json(self) -> serde_json::Map<String, Json> {
		self.0
	}
}

impl<B> Clone for Object<B> {
	fn clone(&self) -> Self {
		Self::new(self.0.clone())
	}
}

impl<B> fmt::Debug for Object<B> {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		self.0.fmt(formatter)
	}
}

impl<B> From<Object<B>> for Value<B> {
	fn from(object: Object<B>) -> Self {
		Self::new(Json::Object(object.0))
	}
}

/// Hidden fields never reach the manifested output, so [`Hidden::Include`]
/// finds nothing [`Hidden::Skip`] does not.
impl<B: Backend> core::Object for Object<B> {
	type Evaluator = B::Evaluator;
	type Value = Value<B>;
	type ValuesIter<'a> =
		std::iter::Map<serde_json::map::Values<'a>, fn(&Json) -> Result<Value<B>, B::Error>>;

	fn has(&self, key: &str, _: Hidden) -> Result<bool, B::Error> {
		Ok(self.0.contains_key(key))
	}
	fn get(&self, key: &str, _: Hidden) -> Result<Option<Value<B>>, B::Error> {
		Ok(self.0.get(key).cloned().map(Value::new))
	}
	fn values(&self) -> Self::ValuesIter<'_> {
		self.0.values().map(|value| Ok(Value::new(value.clone())))
	}
}

/// The arguments a native function was called with, forced and in order.
pub struct Arguments<B>(Vec<Value<B>>);

impl<B> Arguments<B> {
	pub fn new(values: Vec<Value<B>>) -> Self {
		Self(values)
	}

	pub fn into_values(self) -> Vec<Value<B>> {
		self.0
	}
}

impl<B: Backend> core::Arguments for Arguments<B> {
	type Evaluator = B::Evaluator;
}

#[cfg(test)]
mod nesting_tests {
	#[test]
	fn explains_the_json_nesting_limit() {
		let bytes = [vec![b'['; 300], vec![b'0'], vec![b']'; 300]].concat();
		let error = super::parse_json::<serde_json::Value>(&bytes).unwrap_err();
		assert!(
			error.to_string().contains("JSON nesting limit of 128"),
			"{error}"
		);
	}
}
