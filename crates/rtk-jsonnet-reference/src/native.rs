use std::thread::LocalKey;

use rtk_jsonnet_core::TransferSlot;

use crate::core::{Evaluator, EvaluatorError};

/// Names the reference interpreter to the eager values it shares with every
/// other backend that only hands back manifested JSON.
#[derive(Debug)]
pub struct Reference;

thread_local! {
	static TRANSFER: TransferSlot<Value> = const { TransferSlot::new() };
}

impl rtk_jsonnet_eager::Backend for Reference {
	type Evaluator = Evaluator;
	type Error = EvaluatorError;

	fn transfer() -> &'static LocalKey<TransferSlot<Value>> {
		&TRANSFER
	}
}

pub type Value = rtk_jsonnet_eager::Value<Reference>;
pub type Array = rtk_jsonnet_eager::Array<Reference>;
pub type Object = rtk_jsonnet_eager::Object<Reference>;
pub type Arguments = rtk_jsonnet_eager::Arguments<Reference>;
pub type ValueDeserializer = rtk_jsonnet_eager::ValueDeserializer<Reference>;
pub type ValueSerializer = rtk_jsonnet_eager::ValueSerializer<Reference>;
