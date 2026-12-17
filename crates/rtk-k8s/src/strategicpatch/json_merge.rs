//! The three-way JSON Merge Patch used for resources without strategic patch support.

use serde_json::{Map, Value};

use super::DiffError;

/// Compute changes against live state and deletions against the last apply.
/// Arrays are values under JSON Merge Patch and are replaced as a whole.
pub fn create_three_way_json_merge_patch(
	original: Option<&Value>,
	modified: &Value,
	current: &Value,
) -> Result<Value, DiffError> {
	let empty = Value::Object(Map::new());
	let changes = difference(current, modified)
		.and_then(without_deletions)
		.unwrap_or_else(|| empty.clone());
	let mut patch = difference(original.unwrap_or(&empty), modified)
		.and_then(only_deletions)
		.unwrap_or(empty);

	combine(&mut patch, changes)?;
	for key in ["apiVersion", "kind"] {
		if patch.get(key).is_some() {
			return Err(DiffError::PreconditionFailed {
				key: key.to_owned(),
			});
		}
	}
	if patch.pointer("/metadata/name").is_some() {
		return Err(DiffError::PreconditionFailed {
			key: "metadata.name".into(),
		});
	}
	Ok(patch)
}

fn difference(previous: &Value, desired: &Value) -> Option<Value> {
	if previous == desired {
		return None;
	}
	let (Some(previous), Some(desired)) = (previous.as_object(), desired.as_object()) else {
		return Some(desired.clone());
	};
	let mut patch = Map::new();
	for (key, value) in desired {
		match previous.get(key) {
			Some(old) => {
				if let Some(change) = difference(old, value) {
					patch.insert(key.clone(), change);
				}
			}
			None => {
				patch.insert(key.clone(), value.clone());
			}
		}
	}
	for key in previous.keys().filter(|key| !desired.contains_key(*key)) {
		patch.insert(key.clone(), Value::Null);
	}
	Some(Value::Object(patch))
}

fn without_deletions(value: Value) -> Option<Value> {
	match value {
		Value::Null => None,
		Value::Object(map) if !map.is_empty() => {
			let kept: Map<_, _> = map
				.into_iter()
				.filter_map(|(key, value)| Some((key, without_deletions(value)?)))
				.collect();
			(!kept.is_empty()).then_some(Value::Object(kept))
		}
		value => Some(value),
	}
}

fn only_deletions(value: Value) -> Option<Value> {
	match value {
		Value::Null => Some(Value::Null),
		Value::Object(map) => {
			let kept: Map<_, _> = map
				.into_iter()
				.filter_map(|(key, value)| Some((key, only_deletions(value)?)))
				.collect();
			(!kept.is_empty()).then_some(Value::Object(kept))
		}
		_ => None,
	}
}

fn combine(deletions: &mut Value, changes: Value) -> Result<(), DiffError> {
	match (deletions, changes) {
		(Value::Object(deletions), Value::Object(changes)) => {
			for (key, value) in changes {
				if let Some(delete) = deletions.get_mut(&key) {
					combine(delete, value)?;
				} else {
					deletions.insert(key, value);
				}
			}
			Ok(())
		}
		(_, _) => Err(DiffError::JsonMergeConflict),
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use serde_json::json;

	#[test]
	fn replaces_arrays_and_only_deletes_fields_owned_by_the_last_apply() {
		let original = json!({"spec":{"old":1,"items":[{"name":"a"}]}});
		let modified = json!({"spec":{"items":[{"name":"b"}], "empty": {}}});
		let current =
			json!({"spec":{"old":1,"injected":true,"items":[{"name":"a"},{"name":"extra"}]}});
		assert_eq!(
			create_three_way_json_merge_patch(Some(&original), &modified, &current).unwrap(),
			json!({"spec":{"old":null,"items":[{"name":"b"}], "empty": {}}}),
		);
	}

	#[test]
	fn arrays_are_atomic_even_when_only_elements_were_removed() {
		let original = json!({"items":["a","b"]});
		let modified = json!({"items":["a"]});
		let current = json!({"items":["a","b","extra"]});
		assert_eq!(
			create_three_way_json_merge_patch(Some(&original), &modified, &current).unwrap(),
			json!({"items":["a"]}),
		);
	}
}
