//! Integration tests for the diff command using a mock Kubernetes API server.
//!
//! These tests call the actual `diff_environment` entrypoint with a mock
//! ClusterConnection, testing the full diff flow from Jsonnet evaluation through
//! to cluster comparison.

#[path = "test_utils.rs"]
mod test_utils;

use rtk::{
	commands::diff::{diff_environment, ColorMode, DiffOpts},
	k8s::{client::ClusterConnection, diff::DiffStrategy},
};
use rtk_k8s_mock::{DiscoveryMode, HttpMockK8sServer};
use rtk_spec::canonical::EnvironmentSpec;

fn mock_spec() -> EnvironmentSpec {
	let mut spec = EnvironmentSpec::default();
	spec.context_names = vec!["mock-context".into()];
	spec
}

/// Run a diff test with custom options.
///
/// Test structure:
/// - `environment/` - Tanka environment directory
///   - `main.jsonnet` - environment producing manifests
///   - `jsonnetfile.json` - marks the project root
/// - `cluster/` - YAML files representing current cluster state (may include CRDs)
/// - `expected.diff` - expected unified diff output (for normal diff mode)
/// - `expected.txt` - expected text output (for summarize mode, takes precedence)
async fn run_diff_test_with_opts(
	test_dir: &std::path::Path,
	discovery_mode: DiscoveryMode,
	opts: DiffOpts,
) {
	let env_dir = test_dir.join("environment");
	let cluster_dir = test_dir.join("cluster");

	// Load cluster state as manifests
	let cluster_state = test_utils::load_manifests_from_dir(&cluster_dir);
	let (_server, connection) =
		test_utils::setup_connection_from_cluster_state(cluster_state, discovery_mode, true).await;

	// Capture diff output to a buffer
	let mut output = Vec::new();

	// Ensure color is disabled for consistent output
	let opts = DiffOpts {
		color: ColorMode::Never,
		..opts
	};

	// Call the diff_environment entrypoint (evaluates Jsonnet and diffs)
	diff_environment(
		env_dir.as_path(),
		Some(connection),
		rtk_jsonnet::Options::default(),
		opts,
		&mut output,
	)
	.await
	.expect("diff_environment failed");

	// Compare output against expected file (expected.diff or expected.txt)
	let actual = String::from_utf8(output).expect("diff output should be valid UTF-8");
	let expected_diff = test_dir.join("expected.diff");
	let expected_txt = test_dir.join("expected.txt");
	let expected_path = if expected_txt.exists() {
		expected_txt
	} else {
		expected_diff
	};
	let expected = std::fs::read_to_string(&expected_path)
		.unwrap_or_else(|_| panic!("failed to read {}", expected_path.display()));

	assert_eq!(actual, expected, "diff output mismatch");
}

#[cfg(test)]
mod error_tests {
	use assert_matches::assert_matches;
	use rtk::k8s::{
		diff::{DiffEngine, DiffError},
		discovery::DiscoveryError,
	};
	use rtk_k8s_mock::DiscoveryMode;

	use super::*;

	/// Test that diffing a manifest missing apiVersion/kind returns an error.
	#[tokio::test]
	async fn test_diff_malformed_manifest_missing_api_version() {
		let server = HttpMockK8sServer::builder()
			.discovery_mode(DiscoveryMode::Aggregated)
			.build()
			.start()
			.await;

		let spec = mock_spec();
		let connection = ClusterConnection::from_spec_with_kubeconfig(&spec, server.kubeconfig())
			.await
			.expect("failed to create connection");

		let manifests = vec![serde_json::json!({
			"kind": "ConfigMap",
			"metadata": { "name": "test" }
		})];

		let engine = DiffEngine::new(
			connection,
			DiffStrategy::Native,
			"default".to_string(),
			&manifests,
			false,
		)
		.await
		.expect("failed to create engine");

		let result = engine.diff_manifest(&manifests[0]).await;
		assert!(matches!(result, Err(DiffError::MissingApiVersionOrKind)));
	}

	/// Test that diffing a manifest missing metadata.name returns an error.
	#[tokio::test]
	async fn test_diff_malformed_manifest_missing_name() {
		let server = HttpMockK8sServer::builder()
			.discovery_mode(DiscoveryMode::Aggregated)
			.build()
			.start()
			.await;

		let spec = mock_spec();
		let connection = ClusterConnection::from_spec_with_kubeconfig(&spec, server.kubeconfig())
			.await
			.expect("failed to create connection");

		let manifests = vec![serde_json::json!({
			"apiVersion": "v1",
			"kind": "ConfigMap",
			"metadata": {}
		})];

		let engine = DiffEngine::new(
			connection,
			DiffStrategy::Native,
			"default".to_string(),
			&manifests,
			false,
		)
		.await
		.expect("failed to create engine");

		let result = engine.diff_manifest(&manifests[0]).await;
		assert!(matches!(result, Err(DiffError::MissingName)));
	}

	/// Test that an unknown resource type fails API cache construction.
	#[tokio::test]
	async fn test_diff_unknown_resource_type() {
		let server = HttpMockK8sServer::builder()
			.discovery_mode(DiscoveryMode::Aggregated)
			.build()
			.start()
			.await;

		let spec = mock_spec();
		let connection = ClusterConnection::from_spec_with_kubeconfig(&spec, server.kubeconfig())
			.await
			.expect("failed to create connection");

		// Use a CRD that doesn't exist in discovery
		let manifests = vec![serde_json::json!({
			"apiVersion": "custom.example.com/v1",
			"kind": "UnknownResource",
			"metadata": { "name": "test" }
		})];

		let err = DiffEngine::new(
			connection,
			DiffStrategy::Native,
			"default".to_string(),
			&manifests,
			false,
		)
		.await
		.err()
		.expect("expected unknown resource type to fail during engine creation");

		assert_matches!(
			err,
			DiffError::BuildingApiCache(source)
				if matches!(
					*source,
					DiscoveryError::ResourceDiscovery {
						ref api_version,
						ref kind,
						..
					} if api_version == "custom.example.com/v1" && kind == "UnknownResource"
				)
		);
	}

	/// Test that prune without injectLabels returns an error.
	#[tokio::test]
	async fn test_diff_prune_requires_inject_labels() {
		let server = HttpMockK8sServer::builder()
			.discovery_mode(DiscoveryMode::Aggregated)
			.build()
			.start()
			.await;

		let spec = mock_spec();
		let connection = ClusterConnection::from_spec_with_kubeconfig(&spec, server.kubeconfig())
			.await
			.expect("failed to create connection");

		let manifests = vec![serde_json::json!({
			"apiVersion": "v1",
			"kind": "ConfigMap",
			"metadata": { "name": "test", "namespace": "default" },
			"data": {}
		})];

		let engine = DiffEngine::new(
			connection,
			DiffStrategy::Native,
			"default".to_string(),
			&manifests,
			true, // with_prune
		)
		.await
		.expect("failed to create engine");

		// Call diff_all with prune enabled but injectLabels=false
		let result = engine
			.diff_all(&manifests, true, Some("test-label"), false)
			.await;
		assert!(matches!(result, Err(DiffError::PruneRequiresInjectLabels)));
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Generate diff tests for both aggregated and legacy discovery modes.
	///
	/// Usage:
	/// - `diff_test!(test_name)` - run with default DiffOpts
	/// - `diff_test!(test_name, { opts })` - run with custom DiffOpts expression
	macro_rules! diff_test {
		($name:ident) => {
			diff_test!($name, { DiffOpts::default() });
		};
		($name:ident, { $opts:expr }) => {
			paste::paste! {
				#[tokio::test]
				async fn [<$name _aggregated_discovery>]() {
					let test_dir = test_utils::diff_fixture_dir(stringify!($name));
					run_diff_test_with_opts(&test_dir, DiscoveryMode::Aggregated, $opts).await;
				}

				#[tokio::test]
				async fn [<$name _legacy_discovery>]() {
					let test_dir = test_utils::diff_fixture_dir(stringify!($name));
					run_diff_test_with_opts(&test_dir, DiscoveryMode::Legacy, $opts).await;
				}
			}
		};
	}

	// Basic tests with default options
	diff_test!(cluster_scoped);
	diff_test!(configmap_modified);
	diff_test!(configmap_unchanged);
	diff_test!(deployment_modified);
	diff_test!(deployment_nested_changes);
	diff_test!(inject_labels);
	diff_test!(multiple_namespaces);
	diff_test!(multi_resource);
	diff_test!(namespace_not_exists);
	diff_test!(implicit_namespace);
	diff_test!(no_last_applied);
	diff_test!(non_inline_env);

	// Strategic merge patch tests
	diff_test!(strategic_merge_delete);
	diff_test!(strategic_merge_sidecar);
	diff_test!(delete_from_primitive_list);
	diff_test!(retain_keys_volumes);
	diff_test!(service_composite_key);

	// Pruning tests
	diff_test!(resource_deleted, {
		DiffOpts::builder().with_prune(true).build()
	});
	diff_test!(prune_labeled_only, {
		DiffOpts::builder().with_prune(true).build()
	});
	diff_test!(implicit_namespace_prune, {
		DiffOpts::builder().with_prune(true).build()
	});

	#[tokio::test(flavor = "multi_thread")]
	async fn targeted_prune_preview_matches_only_selected_orphans() {
		let test_dir = test_utils::diff_fixture_dir("resource_deleted");
		let resources = test_utils::load_manifests_from_dir(&test_dir.join("cluster"));
		let server = HttpMockK8sServer::builder()
			.resources(resources)
			.build()
			.start()
			.await;
		let config_dir = tempfile::tempdir().unwrap();
		let config = config_dir.path().join("kubeconfig");
		std::fs::write(&config, rtk_yaml::to_string(&server.kubeconfig()).unwrap()).unwrap();
		let expected_diff = std::fs::read(test_dir.join("expected.diff")).unwrap();

		for (target, code, expected) in [
			("ConfigMap/keep-this", 0, &[][..]),
			("ConfigMap/delete-this", 16, expected_diff.as_slice()),
		] {
			for list_modified in [false, true] {
				let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_rtk"));
				command
					.args(["diff", "--with-prune", "--color", "never", "-t", target])
					.arg(test_dir.join("environment"))
					.env("KUBECONFIG", &config);
				let (code, expected) = if list_modified {
					command.arg("--list-modified-envs");
					let listed: &[u8] = if code == 16 { b"prune-test\n" } else { b"" };
					(0, listed)
				} else {
					(code, expected)
				};
				let output = command.output().unwrap();
				assert_eq!(
					output.status.code(),
					Some(code),
					"{target}, list_modified={list_modified}: {}",
					String::from_utf8_lossy(&output.stderr)
				);
				assert_eq!(
					output.stdout, expected,
					"{target}, list_modified={list_modified}"
				);
			}
		}
	}

	// Name filtering test
	diff_test!(multi_inline_env, {
		DiffOpts::builder().name("env-a".to_string()).build()
	});

	// Target filtering test
	diff_test!(target_filter, {
		DiffOpts::builder()
			.target(vec!["ConfigMap/.*".to_string()])
			.build()
	});

	// Strategy tests
	diff_test!(strategy_subset, {
		DiffOpts::builder().strategy(DiffStrategy::Subset).build()
	});
	diff_test!(strategy_server, {
		DiffOpts::builder().strategy(DiffStrategy::Server).build()
	});
	diff_test!(strategy_validate, {
		DiffOpts::builder().strategy(DiffStrategy::Validate).build()
	});

	// Summarize mode test
	diff_test!(summarize, { DiffOpts::builder().summarize(true).build() });

	// CRD tests - custom merge keys from OpenAPI schemas
	diff_test!(crd_merge_keys);
}

/// Client-side diff for CRDs that advertise structured merge metadata.
#[cfg(test)]
mod crd_tests {
	use std::collections::HashMap;

	use indoc::indoc;
	use rtk::k8s::{
		client::ClusterConnection,
		diff::{DiffEngine, DiffStrategy},
	};
	use rtk_k8s_mock::{DiscoveryMode, HttpMockK8sServer, MockApiResource, MockDiscovery};

	/// CRD list-map keys describe server-side apply. A client-side JSON merge patch
	/// replaces the list and preserves live fields outside it.
	#[tokio::test]
	async fn native_diff_rebuilds_the_crd_patch_after_strategic_merge_is_rejected() {
		// Define a CRD OpenAPI schema with custom merge keys
		let crd_schema = serde_json::json!({
			"openapi": "3.0.0",
			"info": { "title": "Example CRD API", "version": "v1" },
			"components": {
				"schemas": {
					"com.example.v1.DatabaseCluster": {
						"x-kubernetes-group-version-kind": [
							{"group": "example.com", "version": "v1", "kind": "DatabaseCluster"}
						],
						"properties": {
							"spec": {
								"$ref": "#/components/schemas/com.example.v1.DatabaseClusterSpec"
							}
						}
					},
					"com.example.v1.DatabaseClusterSpec": {
						"properties": {
							// This is the key field: a list with custom merge keys
							"instances": {
								"type": "array",
								"x-kubernetes-list-map-keys": ["name"],
								"x-kubernetes-list-type": "map",
								"items": {
									"$ref": "#/components/schemas/com.example.v1.Instance"
								}
							}
						}
					},
					"com.example.v1.Instance": {
						"properties": {
							"name": { "type": "string" },
							"replicas": { "type": "integer" },
							"storage": { "type": "string" }
						}
					}
				}
			}
		});

		let mut openapi_schemas = HashMap::new();
		openapi_schemas.insert("apis/example.com/v1".to_string(), crd_schema);

		// Create discovery with the CRD type
		let discovery = MockDiscovery::default().with_group(
			"example.com/v1",
			vec![MockApiResource::namespaced(
				"databaseclusters",
				"DatabaseCluster",
			)],
		);

		// Current cluster state: CRD with two instances
		let cluster_state = vec![serde_json::json!({
			"apiVersion": "example.com/v1",
			"kind": "DatabaseCluster",
			"metadata": {
				"name": "my-db",
				"namespace": "default"
			},
			"spec": {
				"instances": [
					{ "name": "primary", "replicas": 1, "storage": "10Gi" },
					{ "name": "replica", "replicas": 2, "storage": "10Gi" }
				],
				"serverField": "keep me",
				"flags": ["keep", "remove"]
			}
		})];

		// Start mock server with CRD support
		let server = HttpMockK8sServer::builder()
			.discovery_mode(DiscoveryMode::Aggregated)
			.discovery(discovery)
			.openapi_schemas(openapi_schemas)
			.resources(cluster_state)
			.build()
			.start()
			.await;

		let spec = super::mock_spec();
		let connection = ClusterConnection::from_spec_with_kubeconfig(&spec, server.kubeconfig())
			.await
			.expect("failed to create connection");

		// Change the replica and leave the live-only field unspecified.
		let manifests = vec![serde_json::json!({
			"apiVersion": "example.com/v1",
			"kind": "DatabaseCluster",
			"metadata": {
				"name": "my-db",
				"namespace": "default"
			},
			"spec": {
				"instances": [
					{ "name": "primary", "replicas": 1, "storage": "10Gi" },
					{ "name": "replica", "replicas": 3, "storage": "20Gi" }
				],
				"flags": ["keep"]
			}
		})];

		let engine = DiffEngine::new(
			connection,
			DiffStrategy::Native,
			"default".to_string(),
			&manifests,
			false,
		)
		.await
		.expect("failed to create engine");

		let diffs = engine
			.diff_all(&manifests, false, None, false)
			.await
			.expect("diff failed");

		// Get the unified diff output
		assert_eq!(diffs.len(), 1, "expected exactly one diff");
		let diff = &diffs[0];
		let diff_str = diff.unified_diff(DiffStrategy::Native);

		let patches: Vec<_> = server
			.http_exchanges()
			.into_iter()
			.filter(|exchange| exchange.method == "PATCH")
			.collect();
		assert_eq!(patches.len(), 2);
		assert_eq!(patches[0].response_status, 415);
		assert_eq!(
			patches[1].content_type.as_deref(),
			Some("application/merge-patch+json")
		);
		let body: serde_json::Value = serde_json::from_str(&patches[1].request_body).unwrap();
		assert_eq!(
			body["spec"],
			serde_json::json!({
				"instances": manifests[0]["spec"]["instances"],
				"flags": ["keep"]
			})
		);
		assert!(diff.desired_yaml.contains("serverField: keep me"));

		let expected = indoc! {"
			--- a/example.com.v1.DatabaseCluster.default.my-db
			+++ b/example.com.v1.DatabaseCluster.default.my-db
			@@ -6,12 +6,11 @@
			 spec:
			   flags:
			   - keep
			-  - remove
			   instances:
			   - name: primary
			     replicas: 1
			     storage: 10Gi
			   - name: replica
			-    replicas: 2
			-    storage: 10Gi
			+    replicas: 3
			+    storage: 20Gi
			   serverField: keep me
		"};
		assert_eq!(diff_str, expected);
	}
}

#[tokio::test]
async fn native_diff_uses_the_live_openapi_schema_to_preserve_an_injected_container() {
	use rtk::k8s::diff::{DiffEngine, DiffStatus};
	use serde_json::json;

	let desired = json!({
		"apiVersion":"apps/v1", "kind":"Deployment",
		"metadata":{"name":"sample", "namespace":"default"},
		"spec":{"template":{"spec":{"containers":[{"name":"app", "image":"new"}]}}},
	});
	let mut original = desired.clone();
	original["spec"]["template"]["spec"]["containers"][0]["image"] = json!("old");
	let mut current = original.clone();
	current["metadata"]["annotations"]["kubectl.kubernetes.io/last-applied-configuration"] =
		json!(original.to_string());
	current["spec"]["template"]["spec"]["containers"]
		.as_array_mut()
		.unwrap()
		.push(json!({"name":"injected", "image":"sidecar"}));

	let schema = json!({"components":{"schemas":{
		"DeploymentFromServer":{
			"x-kubernetes-group-version-kind":[{"group":"apps","version":"v1","kind":"Deployment"}],
			"properties":{"spec":{"properties":{"template":{"properties":{"spec":{
				"properties":{"containers":{
					"x-kubernetes-patch-strategy":"merge",
					"x-kubernetes-patch-merge-key":"name"
				}}
			}}}}}}
		}
	}}});
	let server = HttpMockK8sServer::builder()
		.resources(vec![current])
		.openapi_schemas([("apis/apps/v1".into(), schema)].into())
		.build()
		.start()
		.await;
	let connection =
		ClusterConnection::from_spec_with_kubeconfig(&mock_spec(), server.kubeconfig())
			.await
			.unwrap();
	let engine = DiffEngine::new(
		connection,
		DiffStrategy::Native,
		"default".into(),
		std::slice::from_ref(&desired),
		false,
	)
	.await
	.unwrap();
	let diff = engine.diff_manifest(&desired).await.unwrap();
	assert_eq!(diff.status, DiffStatus::Modified);
	let rendered: serde_json::Value = serde_saphyr::from_str(&diff.desired_yaml).unwrap();
	assert_eq!(
		rendered["spec"]["template"]["spec"]["containers"],
		json!([
			{"name":"app","image":"new"},
			{"name":"injected","image":"sidecar"}
		])
	);
	assert!(server.http_exchanges().iter().any(|request| request.path
		== "/openapi/v3/apis/apps/v1"
		&& request.response_status == 200));
}

#[tokio::test]
async fn validate_checks_the_batch_before_diffing_with_the_resolved_namespace() {
	use rtk::k8s::diff::DiffEngine;
	use serde_json::json;

	let manifests = ["first", "second"].map(|name| {
		json!({
			"apiVersion":"v1", "kind":"ConfigMap", "metadata":{"name":name},
			"data":{"key":"desired"},
		})
	});
	let server = HttpMockK8sServer::builder().build().start().await;
	let connection =
		ClusterConnection::from_spec_with_kubeconfig(&mock_spec(), server.kubeconfig())
			.await
			.unwrap();
	let engine = DiffEngine::new(
		connection,
		DiffStrategy::Validate,
		"default".into(),
		&manifests,
		false,
	)
	.await
	.unwrap();
	let diffs = engine
		.diff_all(&manifests, false, None, false)
		.await
		.unwrap();
	assert_eq!(diffs.len(), 2);
	let writes: Vec<_> = server
		.http_exchanges()
		.into_iter()
		.filter(|request| matches!(request.method.as_str(), "PATCH" | "POST"))
		.collect();
	let methods: Vec<_> = writes
		.iter()
		.map(|request| request.method.as_str())
		.collect();
	assert_eq!(methods, ["PATCH", "PATCH", "POST", "POST"]);
	for request in writes {
		let manifest: serde_json::Value = serde_json::from_str(&request.request_body).unwrap();
		assert_eq!(manifest["metadata"]["namespace"], "default");
	}
}
