use std::thread::LocalKey;

use rtk_jsonnet_core::TransferSlot;

use crate::evaluator::{Evaluator, EvaluatorError};

/// Names go-jsonnet to the eager values it shares with every other backend
/// that only hands back manifested JSON.
#[derive(Debug)]
pub struct Go;

thread_local! {
	static TRANSFER: TransferSlot<Value> = const { TransferSlot::new() };
}

impl rtk_jsonnet_eager::Backend for Go {
	type Evaluator = Evaluator;
	type Error = EvaluatorError;

	fn transfer() -> &'static LocalKey<TransferSlot<Value>> {
		&TRANSFER
	}
}

pub type Value = rtk_jsonnet_eager::Value<Go>;
pub type Array = rtk_jsonnet_eager::Array<Go>;
pub type Object = rtk_jsonnet_eager::Object<Go>;
pub type Arguments = rtk_jsonnet_eager::Arguments<Go>;
pub type ValueDeserializer = rtk_jsonnet_eager::ValueDeserializer<Go>;
pub type ValueSerializer = rtk_jsonnet_eager::ValueSerializer<Go>;
