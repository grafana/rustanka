//! Fetch and cache the API server's OpenAPI patch schemas.

use std::{
	collections::HashMap,
	fs,
	hash::{DefaultHasher, Hash, Hasher},
	path::PathBuf,
	sync::Arc,
	time::{Duration, SystemTime, UNIX_EPOCH},
};

use kube::{core::GroupVersionKind, Client};
use rtk_k8s::strategicpatch::{OpenApiDocument, OpenApiV3};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, OnceCell, Semaphore};
use tracing::debug;

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct SchemaKey {
	group: String,
	version: String,
}

impl SchemaKey {
	fn from_gvk(gvk: &GroupVersionKind) -> Self {
		Self {
			group: gvk.group.clone(),
			version: gvk.version.clone(),
		}
	}

	fn api_path(&self) -> String {
		if self.group.is_empty() {
			format!("/openapi/v3/api/{}", self.version)
		} else {
			format!("/openapi/v3/apis/{}/{}", self.group, self.version)
		}
	}

	fn cache_filename(&self) -> String {
		format!("{}_{}.json", self.group, self.version)
	}
}

#[derive(Deserialize, Serialize)]
struct CachedSchema<D> {
	data: D,
	cached_at: u64,
	server_version: String,
}

impl<D> CachedSchema<D> {
	const TTL: Duration = Duration::from_secs(24 * 60 * 60);

	fn now() -> u64 {
		SystemTime::now()
			.duration_since(UNIX_EPOCH)
			.unwrap_or_default()
			.as_secs()
	}

	fn is_stale(&self, current_server_version: &str) -> bool {
		Self::now().saturating_sub(self.cached_at) > Self::TTL.as_secs()
			|| self.server_version != current_server_version
	}
}

type SchemaEntry = Arc<OnceCell<Option<Arc<OpenApiDocument>>>>;

/// Share one fetch per API group/version within a diff engine, including misses.
pub struct OpenApiSchemaCache {
	client: Client,
	entries: Mutex<HashMap<SchemaKey, SchemaEntry>>,
	fetch_permits: Semaphore,
	cache_dir: Option<PathBuf>,
	server_version: String,
}

impl OpenApiSchemaCache {
	pub fn new(client: Client, server_url: &str, server_version: &str) -> Self {
		let mut hash = DefaultHasher::new();
		server_url.hash(&mut hash);
		let cache_dir = dirs::cache_dir().map(|path| {
			path.join("rtk/openapi/v2")
				.join(format!("{:016x}", hash.finish()))
		});
		Self {
			client,
			entries: Mutex::default(),
			fetch_permits: Semaphore::new(4),
			cache_dir,
			server_version: server_version.to_owned(),
		}
	}

	pub async fn get_schema(&self, gvk: &GroupVersionKind) -> Option<Arc<OpenApiDocument>> {
		let key = SchemaKey::from_gvk(gvk);
		let entry = self
			.entries
			.lock()
			.await
			.entry(key.clone())
			.or_default()
			.clone();
		entry.get_or_init(|| self.load(&key)).await.clone()
	}

	async fn load(&self, key: &SchemaKey) -> Option<Arc<OpenApiDocument>> {
		let path = self
			.cache_dir
			.as_ref()
			.map(|dir| dir.join(key.cache_filename()));
		if let Some(cached) = path.as_ref().and_then(|path| self.read(path)) {
			return Some(Arc::new(cached));
		}

		let _permit = self.fetch_permits.acquire().await.ok()?;
		let api_path = key.api_path();
		let request = http::Request::get(&api_path).body(vec![]).ok()?;
		let schema = match self.client.request::<OpenApiV3>(request).await {
			Ok(schema) => schema.into_document(),
			Err(error) => {
				debug!(%api_path, %error, "OpenAPI schema unavailable");
				return None;
			}
		};

		if let (Some(path), Some(dir)) = (path, self.cache_dir.as_ref()) {
			let cached = CachedSchema {
				data: &schema,
				cached_at: CachedSchema::<()>::now(),
				server_version: self.server_version.clone(),
			};
			let write = || -> anyhow::Result<()> {
				fs::create_dir_all(dir)?;
				let mut temp = tempfile::NamedTempFile::new_in(dir)?;
				serde_json::to_writer(temp.as_file_mut(), &cached)?;
				temp.persist(&path)?;
				Ok(())
			};
			if let Err(error) = write() {
				debug!(%error, "could not cache OpenAPI schema");
			}
		}
		Some(Arc::new(schema))
	}

	fn read(&self, path: &std::path::Path) -> Option<OpenApiDocument> {
		let bytes = fs::read(path).ok()?;
		let cached: CachedSchema<OpenApiDocument> = serde_json::from_slice(&bytes).ok()?;
		(!cached.is_stale(&self.server_version)).then_some(cached.data)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn test_cache_staleness_ttl() {
		let cached = CachedSchema {
			data: OpenApiDocument::default(),
			cached_at: 0,
			server_version: "v1.28.0".into(),
		};
		assert!(cached.is_stale("v1.28.0"));
	}

	#[test]
	fn test_cache_staleness_version_change() {
		let cached = CachedSchema {
			data: OpenApiDocument::default(),
			cached_at: CachedSchema::<()>::now(),
			server_version: "v1.28.0".into(),
		};
		assert!(!cached.is_stale("v1.28.0"));
		assert!(cached.is_stale("v1.29.0"));
	}
}
