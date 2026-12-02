//! Schema-driven merge metadata for Kubernetes patches.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::types::PatchStrategy;

mod bundled;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MergeType {
	#[default]
	StrategicMergePatch,
	ServerSideApply,
}

/// Keys that identify a list item in the selected patch format.
#[derive(Debug, Clone)]
pub enum MergeKeys<'a> {
	Single(&'a str),
	Borrowed(&'a [String]),
}

impl MergeKeys<'_> {
	pub fn len(&self) -> usize {
		match self {
			Self::Single(_) => 1,
			Self::Borrowed(keys) => keys.len(),
		}
	}

	pub fn is_empty(&self) -> bool {
		self.len() == 0
	}
}

pub struct MergeKeysIter<'a> {
	single: Option<&'a str>,
	keys: std::slice::Iter<'a, String>,
}

impl<'a> Iterator for MergeKeysIter<'a> {
	type Item = &'a str;

	fn next(&mut self) -> Option<Self::Item> {
		self.single
			.take()
			.or_else(|| self.keys.next().map(String::as_str))
	}

	fn size_hint(&self) -> (usize, Option<usize>) {
		let size = usize::from(self.single.is_some()) + self.keys.len();
		(size, Some(size))
	}
}

impl ExactSizeIterator for MergeKeysIter<'_> {}

impl<'a> IntoIterator for &'a MergeKeys<'a> {
	type Item = &'a str;
	type IntoIter = MergeKeysIter<'a>;

	fn into_iter(self) -> Self::IntoIter {
		let (single, keys) = match self {
			MergeKeys::Single(key) => (Some(*key), &[][..]),
			MergeKeys::Borrowed(keys) => (None, *keys),
		};
		MergeKeysIter {
			single,
			keys: keys.iter(),
		}
	}
}

pub trait SchemaLookup {
	fn get_merge_keys(&self, path: &str) -> Option<MergeKeys<'_>>;

	fn has_strategy(&self, _path: &str, _strategy: PatchStrategy) -> bool {
		false
	}

	fn has_retain_keys(&self, path: &str) -> bool {
		self.has_strategy(path, PatchStrategy::RetainKeys)
	}
}

#[derive(Debug, Deserialize, Serialize)]
struct GroupVersionKind {
	group: String,
	version: String,
	kind: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(untagged)]
enum AdditionalProperties {
	Schema(Box<SchemaNode>),
	Allowed(bool),
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct SchemaNode {
	#[serde(rename = "$ref", skip_serializing_if = "Option::is_none")]
	reference: Option<String>,
	#[serde(skip_serializing_if = "HashMap::is_empty")]
	properties: HashMap<String, SchemaNode>,
	#[serde(skip_serializing_if = "Vec::is_empty")]
	all_of: Vec<SchemaNode>,
	#[serde(skip_serializing_if = "Option::is_none")]
	items: Option<Box<SchemaNode>>,
	#[serde(skip_serializing_if = "Option::is_none")]
	additional_properties: Option<AdditionalProperties>,
	#[serde(
		rename = "x-kubernetes-group-version-kind",
		skip_serializing_if = "Vec::is_empty"
	)]
	gvks: Vec<GroupVersionKind>,
	#[serde(
		rename = "x-kubernetes-patch-strategy",
		skip_serializing_if = "Option::is_none"
	)]
	patch_strategy: Option<String>,
	#[serde(
		rename = "x-kubernetes-patch-merge-key",
		skip_serializing_if = "Option::is_none"
	)]
	patch_merge_key: Option<String>,
	#[serde(
		rename = "x-kubernetes-list-type",
		skip_serializing_if = "Option::is_none"
	)]
	list_type: Option<String>,
	#[serde(
		rename = "x-kubernetes-list-map-keys",
		skip_serializing_if = "Vec::is_empty"
	)]
	list_map_keys: Vec<String>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(transparent)]
pub struct OpenApiDocument {
	schemas: HashMap<String, SchemaNode>,
}

#[derive(Deserialize)]
pub struct OpenApiV3 {
	components: OpenApiComponents,
}

#[derive(Deserialize)]
struct OpenApiComponents {
	schemas: OpenApiDocument,
}

impl OpenApiV3 {
	pub fn into_document(self) -> OpenApiDocument {
		self.components.schemas
	}
}

impl OpenApiDocument {
	pub fn schema(&self, api_version: &str, kind: &str) -> Option<OpenApiSchema<'_>> {
		self.root(api_version, kind).map(|root| {
			OpenApiSchema::from_root(
				SchemaSource::Live(self),
				Some(root),
				MergeType::StrategicMergePatch,
			)
		})
	}

	fn root(&self, api_version: &str, kind: &str) -> Option<&SchemaNode> {
		let (group, version) = api_version.split_once('/').unwrap_or(("", api_version));
		self.schemas.values().find(|node| {
			node.gvks
				.iter()
				.any(|gvk| gvk.group == group && gvk.version == version && gvk.kind == kind)
		})
	}
}

#[derive(Debug)]
enum SchemaSource<'a> {
	Live(&'a OpenApiDocument),
	Bundled,
}

impl<'a> SchemaSource<'a> {
	fn component(&self, name: &str) -> Option<&'a SchemaNode> {
		match self {
			Self::Live(document) => document.schemas.get(name),
			Self::Bundled => bundled::component(name),
		}
	}

	fn reference(&self, reference: &str) -> Option<&'a SchemaNode> {
		let name = reference
			.strip_prefix("#/components/schemas/")
			.or_else(|| reference.strip_prefix("#/definitions/"))?;
		if name.contains('~') {
			self.component(&name.replace("~1", "/").replace("~0", "~"))
		} else {
			self.component(name)
		}
	}
}

pub type BuiltinSchemaLookup = OpenApiSchema<'static>;

/// A resource's root schema and the document that resolves its references.
#[derive(Debug)]
pub struct OpenApiSchema<'a> {
	source: SchemaSource<'a>,
	root: Option<&'a SchemaNode>,
	merge_type: MergeType,
}

impl OpenApiSchema<'static> {
	pub fn new(api_version: &str, kind: &str) -> Self {
		Self::with_merge_type(api_version, kind, MergeType::StrategicMergePatch)
	}

	pub fn with_merge_type(api_version: &str, kind: &str, merge_type: MergeType) -> Self {
		Self::from_root(
			SchemaSource::Bundled,
			bundled::root(api_version, kind),
			merge_type,
		)
	}

	pub fn for_type(schema_type: &str) -> Self {
		Self::for_type_with_merge_type(schema_type, MergeType::StrategicMergePatch)
	}

	pub fn for_type_with_merge_type(schema_type: &str, merge_type: MergeType) -> Self {
		Self::from_root(
			SchemaSource::Bundled,
			bundled::component(schema_type),
			merge_type,
		)
	}
}

impl<'a> OpenApiSchema<'a> {
	fn from_root(
		source: SchemaSource<'a>,
		root: Option<&'a SchemaNode>,
		merge_type: MergeType,
	) -> Self {
		Self {
			source,
			root,
			merge_type,
		}
	}

	fn at(&self, path: &str) -> Option<&'a SchemaNode> {
		let mut node = self.root?;
		for part in path.split('.').filter(|segment| !segment.is_empty()) {
			node = if part == "[]" {
				self.find(node, |node| node.items.as_deref())?
			} else {
				self.find(node, |node| node.properties.get(part))
					.or_else(|| {
						self.find(node, |node| match node.additional_properties.as_ref()? {
							AdditionalProperties::Schema(schema) => Some(schema.as_ref()),
							AdditionalProperties::Allowed(_) => None,
						})
					})?
			};
		}
		Some(node)
	}

	fn find<T>(
		&self,
		node: &'a SchemaNode,
		select: impl Fn(&'a SchemaNode) -> Option<T>,
	) -> Option<T> {
		let mut pending = vec![node];
		let mut visited = HashSet::new();
		while let Some(node) = pending.pop() {
			if let Some(value) = select(node) {
				return Some(value);
			}
			pending.extend(node.all_of.iter().rev());
			if let Some(reference) = node.reference.as_deref() {
				if visited.insert(reference) {
					pending.extend(self.source.reference(reference));
				}
			}
		}
		None
	}

	fn strategy(&self, node: &'a SchemaNode, strategy: PatchStrategy) -> bool {
		self.find(node, |node| node.patch_strategy.as_deref())
			.is_some_and(|strategies| {
				strategies
					.split(',')
					.any(|value| value.trim().parse() == Ok(strategy))
			})
	}
}

impl SchemaLookup for OpenApiSchema<'_> {
	fn get_merge_keys(&self, path: &str) -> Option<MergeKeys<'_>> {
		let node = self.at(path)?;
		if self.merge_type == MergeType::ServerSideApply {
			match self.find(node, |node| node.list_type.as_deref()) {
				Some("map") => {
					return self.find(node, |node| {
						(!node.list_map_keys.is_empty())
							.then_some(MergeKeys::Borrowed(&node.list_map_keys))
					})
				}
				Some(_) => return None,
				None => {}
			}
		}
		if self.strategy(node, PatchStrategy::Merge) {
			return self
				.find(node, |node| node.patch_merge_key.as_deref())
				.map(MergeKeys::Single);
		}
		None
	}

	fn has_strategy(&self, path: &str, strategy: PatchStrategy) -> bool {
		self.at(path)
			.is_some_and(|node| self.strategy(node, strategy))
	}
}
#[cfg(test)]
mod tests {

	use rstest::rstest;

	use super::*;

	#[rstest]
	// Default merge type is StrategicMergePatch, so ports use single key
	#[case("apps/v1", "Deployment", "spec.template.spec.containers", Some(vec!["name"]))]
	#[case("apps/v1", "Deployment", "spec.template.spec.volumes", Some(vec!["name"]))]
	#[case("apps/v1", "Deployment", "spec.template.spec.containers.[].env", Some(vec!["name"]))]
	#[case("apps/v1", "Deployment", "spec.template.spec.containers.[].ports", Some(vec!["containerPort"]))]
	#[case("apps/v1", "Deployment", "spec.template.spec.containers.[].volumeMounts", Some(vec!["mountPath"]))]
	#[case("apps/v1", "Deployment", "spec.template.spec.initContainers", Some(vec!["name"]))]
	#[case("v1", "Pod", "spec.containers", Some(vec!["name"]))]
	#[case("v1", "Pod", "spec.volumes", Some(vec!["name"]))]
	#[case("v1", "Service", "spec.ports", Some(vec!["port"]))]
	#[case("apps/v1", "Deployment", "spec.replicas", None)]
	#[case("apps/v1", "Deployment", "metadata.name", None)]
	fn test_builtin_lookup(
		#[case] api_version: &str,
		#[case] kind: &str,
		#[case] path: &str,
		#[case] expected: Option<Vec<&str>>,
	) {
		let lookup = BuiltinSchemaLookup::new(api_version, kind);
		let result = lookup.get_merge_keys(path);
		let result_vec: Option<Vec<&str>> = result.as_ref().map(|k| k.into_iter().collect());
		assert_eq!(result_vec, expected);
	}

	#[test]
	fn test_builtin_lookup_ssa_vs_smp() {
		// Test that SSA and SMP return different keys for ports
		let smp_lookup = BuiltinSchemaLookup::new("v1", "Service");
		let ssa_lookup =
			BuiltinSchemaLookup::with_merge_type("v1", "Service", MergeType::ServerSideApply);

		let smp_keys = smp_lookup.get_merge_keys("spec.ports");
		let ssa_keys = ssa_lookup.get_merge_keys("spec.ports");

		assert_eq!(
			smp_keys.as_ref().map(|k| k.into_iter().collect::<Vec<_>>()),
			Some(vec!["port"])
		);
		assert_eq!(
			ssa_keys.as_ref().map(|k| k.into_iter().collect::<Vec<_>>()),
			Some(vec!["port", "protocol"])
		);
	}

	#[test]
	fn walks_live_inline_and_referenced_schemas_without_kind_or_path_conventions() {
		let doc = serde_json::json!({"components": {"schemas": {
			"arbitrary name": {
				"x-kubernetes-group-version-kind": [{"group":"example.com","version":"v7","kind":"Widget"}],
				"properties": {
					"spec": {"properties": {
						"items": {"x-kubernetes-patch-merge-key":"id","x-kubernetes-patch-strategy":"merge",
							"items":{"allOf":[{"$ref":"#/components/schemas/Entry"}]}},
						"labels": {"additionalProperties": {"properties": {
							"entries":{"x-kubernetes-patch-merge-key":"name","x-kubernetes-patch-strategy":"merge"}
						}}}
					}}
				}
			},
			"Entry": {"properties":{"children":{"x-kubernetes-patch-merge-key":"code","x-kubernetes-patch-strategy":"merge,retainKeys"}}}
		}}});
		let document: super::OpenApiV3 = serde_json::from_value(doc).unwrap();
		let lookup = document.into_document();
		let lookup = lookup.schema("example.com/v7", "Widget").unwrap();
		let key = |path| {
			lookup
				.get_merge_keys(path)
				.unwrap()
				.into_iter()
				.collect::<Vec<_>>()
				.join(",")
		};
		assert_eq!(key("spec.items"), "id");
		assert_eq!(key("spec.items.[].children"), "code");
		assert_eq!(key("spec.labels.some-label.entries"), "name");
		assert!(lookup.has_retain_keys("spec.items.[].children"));
		assert!(lookup
			.get_merge_keys("spec.items.unknown.children")
			.is_none());
		assert!(BuiltinSchemaLookup::new("example.com/v7", "Widget")
			.get_merge_keys("spec.template.spec.containers")
			.is_none());
	}

	#[test]
	fn handles_reference_cycles_and_explicit_atomic_lists() {
		let document: OpenApiDocument = serde_json::from_value(serde_json::json!({
			"A": {"allOf":[{"$ref":"#/definitions/A"}], "properties":{"values":{
				"x-kubernetes-list-type":"atomic", "x-kubernetes-patch-strategy":"merge",
				"x-kubernetes-patch-merge-key":"id"
			}}}
		}))
		.unwrap();
		let schema = OpenApiSchema::from_root(
			SchemaSource::Live(&document),
			document.schemas.get("A"),
			MergeType::ServerSideApply,
		);
		assert!(schema.get_merge_keys("values").is_none());
		assert!(schema.get_merge_keys("missing").is_none());
	}
	#[rstest]
	#[case("v1", "Pod", true)]
	#[case("apps/v1", "Deployment", true)]
	#[case("batch/v1", "CronJob", true)]
	#[case("networking.k8s.io/v1", "Ingress", true)]
	#[case("custom.example.com/v1", "Widget", false)]
	#[case("v2", "Pod", false)]
	fn bundled_schema_coverage_is_per_resource(
		#[case] version: &str,
		#[case] kind: &str,
		#[case] exists: bool,
	) {
		assert_eq!(bundled::root(version, kind).is_some(), exists);
	}

	#[rstest]
	#[case("ServiceSpec", "ports", &["port"], &["port", "protocol"])]
	#[case("Container", "ports", &["containerPort"], &["containerPort", "protocol"])]
	#[case("PodSpec", "topologySpreadConstraints", &["topologyKey"], &["topologyKey", "whenUnsatisfiable"])]
	#[case("PodSpec", "containers", &["name"], &["name"])]
	fn bundled_schema_distinguishes_strategic_and_apply_keys(
		#[case] name: &str,
		#[case] field: &str,
		#[case] smp: &[&str],
		#[case] ssa: &[&str],
	) {
		let name = format!("io.k8s.api.core.v1.{name}");
		for (mode, expected) in [
			(MergeType::StrategicMergePatch, smp),
			(MergeType::ServerSideApply, ssa),
		] {
			let lookup = BuiltinSchemaLookup::for_type_with_merge_type(&name, mode);
			assert_eq!(
				lookup
					.get_merge_keys(field)
					.unwrap()
					.into_iter()
					.collect::<Vec<_>>(),
				expected
			);
		}
	}

	#[test]
	fn unknown_type_or_field_has_no_merge_keys() {
		assert!(BuiltinSchemaLookup::for_type("unknown")
			.get_merge_keys("containers")
			.is_none());
		assert!(BuiltinSchemaLookup::new("v1", "Pod")
			.get_merge_keys("spec.unknownField")
			.is_none());
	}
}
