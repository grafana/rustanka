//! Kubernetes resource apply engine.
//!
//! This module implements the logic for applying manifests to a cluster
//! using either client-side or server-side apply strategies.

use kube::{
	api::{DeleteParams, DynamicObject, Patch, PatchParams},
	core::GroupVersionKind,
	Client,
};
use thiserror::Error;
use tracing::instrument;

use super::{
	discovery::{ApiResourceCache, DiscoveryError},
	resource::{ensure_annotations, ManifestIdentityError, ResolvedResource, ResourceId},
};

/// Errors that can occur during apply operations.
#[derive(Debug, Error)]
pub enum ApplyError {
	#[error("timed out waiting for the API for {kind}/{name} after installing its CRD")]
	DiscoveryTimeout { kind: String, name: String },
	#[error("manifest missing apiVersion or kind")]
	MissingApiVersionOrKind,

	#[error("manifest missing metadata.name")]
	MissingName,

	#[error("unknown resource type: {api_version}/{kind}")]
	UnknownResourceType { api_version: String, kind: String },

	#[error("building API resource cache")]
	BuildingApiCache(#[source] Box<DiscoveryError>),

	#[error("applying {kind}/{name}")]
	ApplyFailed {
		kind: String,
		name: String,
		#[source]
		source: Box<kube::Error>,
	},

	#[error("deleting {kind}/{name}")]
	DeleteFailed {
		kind: String,
		name: String,
		#[source]
		source: Box<kube::Error>,
	},

	#[error("converting manifest to DynamicObject")]
	ManifestConversion(#[source] serde_json::Error),
}

impl From<ManifestIdentityError> for ApplyError {
	fn from(error: ManifestIdentityError) -> Self {
		match error {
			ManifestIdentityError::MissingApiVersionOrKind => Self::MissingApiVersionOrKind,
			ManifestIdentityError::MissingName => Self::MissingName,
		}
	}
}

impl ApplyError {
	fn is_missing_discovery(&self) -> bool {
		match self {
			Self::UnknownResourceType { .. } => true,
			Self::BuildingApiCache(error) => matches!(error.as_ref(),
				DiscoveryError::ResourceDiscovery { source: kube::Error::Api(response), .. } if response.code == 404),
			_ => false,
		}
	}
}

/// Engine for applying resources to a Kubernetes cluster.
pub struct ApplyEngine {
	client: Client,
	default_namespace: String,
	server_side: bool,
	force: bool,
}

impl ApplyEngine {
	/// Create a new apply engine.
	pub fn new(client: Client, default_namespace: String, server_side: bool, force: bool) -> Self {
		Self {
			client,
			default_namespace,
			server_side,
			force,
		}
	}

	/// Apply a single manifest to the cluster.
	#[allow(dead_code, reason = "used by library callers")]
	pub async fn apply_manifest(&self, manifest: &serde_json::Value) -> Result<(), ApplyError> {
		let resource = self.discover(ResourceId::from_manifest(manifest)?).await?;
		self.apply_resolved(&resource, manifest).await
	}

	pub(crate) async fn apply_prepared(
		&self,
		resource: &ResolvedResource,
		manifest: &serde_json::Value,
		pending: bool,
	) -> Result<(), ApplyError> {
		if !pending {
			return self.apply_resolved(resource, manifest).await;
		}

		use std::time::Duration;
		use tokio::time::Instant;
		let deadline = Instant::now() + Duration::from_secs(30);
		// A CRD's declared endpoint becomes usable only once discovery sees it.
		loop {
			match self.discover(resource.id.clone()).await {
				Ok(resource) => return self.apply_resolved(&resource, manifest).await,
				Err(error) if error.is_missing_discovery() => {
					if Instant::now() >= deadline {
						return Err(ApplyError::DiscoveryTimeout {
							kind: resource.id.gvk.kind.clone(),
							name: resource.id.name.clone(),
						});
					}
					tokio::time::sleep(Duration::from_millis(200)).await;
				}
				Err(error) => return Err(error),
			}
		}
	}

	async fn discover(&self, id: ResourceId) -> Result<ResolvedResource, ApplyError> {
		let cache = ApiResourceCache::build(&self.client, [id.gvk.clone()].into(), false)
			.await
			.map_err(|error| ApplyError::BuildingApiCache(Box::new(error)))?;
		let discovered = cache
			.lookup(&id.gvk)
			.ok_or_else(|| ApplyError::UnknownResourceType {
				api_version: id.gvk.api_version(),
				kind: id.gvk.kind.clone(),
			})?;
		Ok(id.resolve(discovered.clone(), &self.default_namespace))
	}

	#[instrument(skip_all, fields(kind = %resource.id.gvk.kind, name = %resource.id.name))]
	async fn apply_resolved(
		&self,
		resource: &ResolvedResource,
		manifest: &serde_json::Value,
	) -> Result<(), ApplyError> {
		let api = resource.api(&self.client);
		let id = &resource.id;
		let manifest = ensure_annotations(manifest);

		let result = if self.server_side {
			let mut params = PatchParams::apply("tanka");
			params.force = self.force;
			api.patch(&id.name, &params, &Patch::Apply(&manifest)).await
		} else {
			let params = PatchParams {
				force: self.force,
				..Default::default()
			};
			let result = api
				.patch(&id.name, &params, &Patch::Strategic(&manifest))
				.await;
			let result = match result {
				Err(kube::Error::Api(ref error)) if error.code == 415 => {
					api.patch(&id.name, &params, &Patch::Merge(&manifest)).await
				}
				result => result,
			};
			match result {
				Err(kube::Error::Api(ref error)) if error.code == 404 => {
					let object: DynamicObject =
						serde_json::from_value(manifest).map_err(ApplyError::ManifestConversion)?;
					api.create(&Default::default(), &object).await
				}
				result => result,
			}
		};

		result
			.map(|_| ())
			.map_err(|source| ApplyError::ApplyFailed {
				kind: id.gvk.kind.clone(),
				name: id.name.clone(),
				source: Box::new(source),
			})
	}

	/// Delete a resource from the cluster.
	#[instrument(skip(self), fields(kind = %gvk.kind, name = %name))]
	pub async fn delete_resource(
		&self,
		gvk: &GroupVersionKind,
		name: &str,
		namespace: Option<&str>,
	) -> Result<(), ApplyError> {
		self.delete_resource_with_options(gvk, name, namespace, None, false)
			.await
			.map(|_| ())
	}

	pub async fn delete_resource_with_options(
		&self,
		gvk: &GroupVersionKind,
		name: &str,
		namespace: Option<&str>,
		dry_run: Option<&str>,
		force: bool,
	) -> Result<Option<String>, ApplyError> {
		let id = ResourceId {
			gvk: gvk.clone(),
			name: name.to_owned(),
			namespace: namespace.map(str::to_owned),
		};
		self.delete_id(id, dry_run, force).await
	}

	pub(crate) async fn delete_id(
		&self,
		id: ResourceId,
		dry_run: Option<&str>,
		force: bool,
	) -> Result<Option<String>, ApplyError> {
		let resource = self.discover(id).await?;
		let api = resource.api(&self.client);
		let ResourceId { gvk, name, .. } = resource.id;

		if dry_run == Some("client") {
			return Ok(None);
		}

		let delete_params = DeleteParams {
			dry_run: dry_run == Some("server"),
			grace_period_seconds: force.then_some(0),
			..Default::default()
		};

		match api.delete(&name, &delete_params).await {
			Ok(_) => {}
			Err(kube::Error::Api(error)) if error.code == 404 => {
				return Ok(Some(error.to_string()));
			}
			Err(error) => {
				return Err(ApplyError::DeleteFailed {
					kind: gvk.kind,
					name,
					source: Box::new(error),
				});
			}
		}

		Ok(None)
	}
}
