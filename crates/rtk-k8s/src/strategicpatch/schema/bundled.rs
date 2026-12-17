use std::sync::OnceLock;

use super::SchemaNode;

// Both indexes are sorted by the generator.
include!("../../../schema/builtin.rs");

// Decode each component only when the walker reaches it. Keep the slots
// separate from the index so untouched slots take no space in the binary.
static DECODED: [OnceLock<SchemaNode>; COMPONENTS.len()] =
	[const { OnceLock::new() }; COMPONENTS.len()];

pub(super) fn root(api_version: &str, kind: &str) -> Option<&'static SchemaNode> {
	let index = ROOTS
		.binary_search_by_key(&(api_version, kind), |&(version, kind, _)| (version, kind))
		.ok()?;
	component(ROOTS[index].2)
}

pub(super) fn component(name: &str) -> Option<&'static SchemaNode> {
	let index = COMPONENTS
		.binary_search_by_key(&name, |&(name, _)| name)
		.ok()?;
	Some(DECODED[index].get_or_init(|| {
		serde_json::from_str(COMPONENTS[index].1).expect("bundled Kubernetes patch schema is valid")
	}))
}
