use kube::{
	api::{Api, DynamicObject},
	core::GroupVersionKind,
	Client,
};
use serde_json::Value;
use thiserror::Error;

use super::{
	discovery::{gvk_from_manifest, DiscoveredResource},
	ResourceScope,
};

#[derive(Debug, Error)]
pub(crate) enum ManifestIdentityError {
	#[error("manifest missing apiVersion or kind")]
	MissingApiVersionOrKind,
	#[error("manifest missing metadata.name")]
	MissingName,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct ResourceId {
	pub(crate) gvk: GroupVersionKind,
	pub(crate) name: String,
	pub(crate) namespace: Option<String>,
}

impl ResourceId {
	pub(crate) fn from_manifest(manifest: &Value) -> Result<Self, ManifestIdentityError> {
		Ok(Self {
			gvk: gvk_from_manifest(manifest)
				.ok_or(ManifestIdentityError::MissingApiVersionOrKind)?,
			name: manifest
				.pointer("/metadata/name")
				.and_then(Value::as_str)
				.ok_or(ManifestIdentityError::MissingName)?
				.to_owned(),
			namespace: manifest
				.pointer("/metadata/namespace")
				.and_then(Value::as_str)
				.map(str::to_owned),
		})
	}

	pub(crate) fn resolve(
		mut self,
		discovered: DiscoveredResource,
		default_namespace: &str,
	) -> ResolvedResource {
		match discovered.scope {
			ResourceScope::Namespaced => {
				self.namespace
					.get_or_insert_with(|| default_namespace.to_owned());
			}
			ResourceScope::ClusterWide => self.namespace = None,
		}
		ResolvedResource {
			id: self,
			discovered,
		}
	}
}

#[derive(Clone)]
pub(crate) struct ResolvedResource {
	pub(crate) id: ResourceId,
	pub(crate) discovered: DiscoveredResource,
}

impl ResolvedResource {
	pub(crate) fn api(&self, client: &Client) -> Api<DynamicObject> {
		self.discovered.api(client, self.id.namespace.as_deref())
	}
}

impl DiscoveredResource {
	pub(crate) fn api(&self, client: &Client, namespace: Option<&str>) -> Api<DynamicObject> {
		match namespace {
			Some(namespace) => Api::namespaced_with(client.clone(), namespace, &self.api_resource),
			None => Api::all_with(client.clone(), &self.api_resource),
		}
	}
}

pub(super) fn ensure_annotations(manifest: &Value) -> Value {
	let mut manifest = manifest.clone();
	if let Some(metadata) = manifest.get_mut("metadata").and_then(Value::as_object_mut) {
		metadata
			.entry("annotations")
			.or_insert_with(|| serde_json::json!({}));
	}
	manifest
}
