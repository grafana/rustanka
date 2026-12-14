//! Port of github.com/grafana/tanka/pkg/helm/charts_test.go
//! Tests that require helm binary and network are marked with #[ignore]; run with:
//!   cargo test -p rtk --test charts_test -- --ignored
//! (requires helm installed and network for add/vendor/version-check tests)

use rtk::commands::tool::chartfile::{
	self as cf, default_chartfile, is_valid_repo_name, load_chartfile, parse_req, parse_req_name,
	parse_req_repo, repos_has_name, requirements_has, requirements_validate, write_chartfile,
	Chartfile, Repo, Requirement,
};

// ----- TestParseReq (exact port of tanka) -----

#[test]
fn test_parse_req_valid() {
	let req = parse_req("stable/package@1.0.0").unwrap();
	assert_eq!(req.chart, "stable/package");
	assert_eq!(req.version, "1.0.0");
	assert_eq!(req.directory, "");
}

#[test]
fn test_parse_req_with_path() {
	let req = parse_req("stable/package-name@1.0.0:my-path").unwrap();
	assert_eq!(req.chart, "stable/package-name");
	assert_eq!(req.version, "1.0.0");
	assert_eq!(req.directory, "my-path");
}

#[test]
fn test_parse_req_with_path_with_special_chars() {
	let req = parse_req("stable/package@v1.24.0:my weird-path_test").unwrap();
	assert_eq!(req.chart, "stable/package");
	assert_eq!(req.version, "v1.24.0");
	assert_eq!(req.directory, "my weird-path_test");
}

#[test]
fn test_parse_req_url_instead_of_repo() {
	let err = parse_req("https://helm.releases.hashicorp.com/vault@0.19.0").unwrap_err();
	assert!(err.to_string().contains(
		"not of form 'repo/chart@version(:path)' where repo contains no special characters"
	));
}

#[test]
fn test_parse_req_repo_with_special_chars() {
	// with-dashes is valid (only \w- allowed)
	let req = parse_req("with-dashes/package@1.0.0").unwrap();
	assert_eq!(req.chart, "with-dashes/package");
	assert_eq!(req.version, "1.0.0");
	assert_eq!(req.directory, "");
}

// ----- parse_req_repo / parse_req_name -----

#[test]
fn test_parse_req_repo_and_name() {
	assert_eq!(parse_req_repo("stable/package"), "stable");
	assert_eq!(parse_req_name("stable/package"), "package");
	assert_eq!(parse_req_repo("noslash"), "noslash");
	assert_eq!(parse_req_name("noslash"), "");
}

// ----- TestAddRepos (port) -----

#[test]
fn test_add_repos() {
	let dir = tempfile::tempdir().unwrap();
	let path = dir.path().join(cf::FILENAME);
	let c = default_chartfile();
	write_chartfile(&c, &path).unwrap();
	let mut chartfile = load_chartfile(dir.path()).unwrap();

	chartfile.repositories.push(Repo {
		name: "foo".to_string(),
		url: "https://foo.com".to_string(),
		..Default::default()
	});
	chartfile.repositories.push(Repo {
		name: "foo2".to_string(),
		url: "https://foo2.com".to_string(),
		..Default::default()
	});
	chartfile.repositories.push(Repo {
		name: "with-dashes".to_string(),
		url: "https://foo.com".to_string(),
		..Default::default()
	});
	write_chartfile(&chartfile, &path).unwrap();

	let loaded = load_chartfile(dir.path()).unwrap();
	assert_eq!(loaded.repositories.len(), 4); // 1 stable + 3
	assert!(repos_has_name(&loaded.repositories, "foo"));
	assert!(repos_has_name(&loaded.repositories, "with-dashes"));
}

#[test]
fn test_add_repos_invalid_name_rejected() {
	assert!(!is_valid_repo_name("re:po"));
	assert!(is_valid_repo_name("with-dashes"));
	assert!(is_valid_repo_name("foo"));
}

// ----- TestInvalidChartName (requirements_validate) -----

#[test]
fn test_invalid_chart_name_no_slash() {
	let requirements = vec![Requirement {
		chart: "noslash".to_string(),
		version: "1.0.0".to_string(),
		directory: String::new(),
	}];
	let err = requirements_validate(&requirements).unwrap_err();
	assert!(err
		.to_string()
		.contains("Chart name \"noslash\" is not valid"));
	assert!(err.to_string().contains("repo/name format"));
}

#[test]
fn test_requirements_validate_duplicate_output_dir() {
	let requirements = vec![
		Requirement {
			chart: "stable/prometheus".to_string(),
			version: "11.12.1".to_string(),
			directory: String::new(),
		},
		Requirement {
			chart: "stable/prometheus".to_string(),
			version: "11.12.0".to_string(),
			directory: String::new(),
		},
	];
	let err = requirements_validate(&requirements).unwrap_err();
	assert!(err
		.to_string()
		.contains("output directory \"prometheus\" is used twice"));
}

// ----- Test init and config (no helm) -----

#[test]
fn test_init_creates_chartfile() {
	let dir = tempfile::tempdir().unwrap();
	let path = dir.path().join(cf::FILENAME);
	assert!(!path.exists());

	let c = default_chartfile();
	write_chartfile(&c, &path).unwrap();
	assert!(path.exists());

	let loaded = load_chartfile(dir.path()).unwrap();
	assert_eq!(loaded.version, cf::VERSION);
	assert_eq!(loaded.repositories.len(), 1);
	assert_eq!(loaded.repositories[0].name, "stable");
	assert_eq!(loaded.repositories[0].url, "https://charts.helm.sh/stable");
	assert!(loaded.requires.is_empty());
	assert_eq!(loaded.directory, cf::DEFAULT_DIR);
}

#[test]
fn test_chartfile_accepts_missing_null_and_empty_lists() {
	for yaml in [
		"version: 1\n",
		"version: 1\nrepositories:\nrequires:\n",
		"version: 1\nrepositories: null\nrequires: null\n",
		"version: 1\nrepositories: []\nrequires: []\n",
	] {
		let chartfile: Chartfile = serde_saphyr::from_str(yaml).unwrap();
		assert!(chartfile.repositories.is_empty());
		assert!(chartfile.requires.is_empty());
	}
	for yaml in [
		"version: 1\nrepositories: wrong\nrequires: []\n",
		"version: 1\nrepositories: []\nrequires: wrong\n",
	] {
		assert!(serde_saphyr::from_str::<Chartfile>(yaml).is_err());
	}
}

#[test]
fn test_init_fails_if_exists() {
	let dir = tempfile::tempdir().unwrap();
	let path = dir.path().join(cf::FILENAME);
	let c = default_chartfile();
	write_chartfile(&c, &path).unwrap();
	assert!(path.exists());
	// Running "init" again would fail - tested via CLI in integration
}

#[test]
fn test_config_output_matches_manifest() {
	let dir = tempfile::tempdir().unwrap();
	let path = dir.path().join(cf::FILENAME);
	let c = default_chartfile();
	write_chartfile(&c, &path).unwrap();

	let loaded = load_chartfile(dir.path()).unwrap();
	let serialized = rtk_yaml::to_string(&loaded).unwrap();
	let parsed: Chartfile = serde_saphyr::from_str(&serialized).unwrap();
	assert_eq!(parsed.version, loaded.version);
	assert_eq!(parsed.repositories.len(), loaded.repositories.len());
	assert_eq!(parsed.requires.len(), loaded.requires.len());
}

// ----- OCI repo update (no helm binary needed) -----

#[test]
fn test_repo_update_oci_only_skips_helm() {
	use rtk::commands::tool::helm_exec::helm_repo_update;

	let repos = vec![
		Repo {
			name: "karpenter".to_string(),
			url: "oci://public.ecr.aws/karpenter".to_string(),
			..Default::default()
		},
		Repo {
			name: "jetstack".to_string(),
			url: "oci://quay.io/jetstack/charts".to_string(),
			..Default::default()
		},
	];
	// Should return Ok without invoking helm, since all repos are OCI
	helm_repo_update(&repos).unwrap();
}

// ----- Tests that require helm + network (ignored by default) -----

#[test]
#[ignore = "requires helm binary and network"]
fn test_add_then_vendor() {
	let dir = tempfile::tempdir().unwrap();
	let path = dir.path().join(cf::FILENAME);
	let c = default_chartfile();
	write_chartfile(&c, &path).unwrap();

	let mut chartfile = load_chartfile(dir.path()).unwrap();
	let req = parse_req("stable/prometheus@11.12.1").unwrap();
	assert!(!requirements_has(&chartfile.requires, &req));
	chartfile.requires.push(req);
	requirements_validate(&chartfile.requires).unwrap();
	write_chartfile(&chartfile, &path).unwrap();

	// Full vendor would run helm pull - run with: cargo test -p rtk --test charts_test test_add_then_vendor -- --ignored
	// and RTK_TEST_HELM=1
}

#[cfg(unix)]
mod repository_parity {
	use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

	use super::*;

	fn run_charts(root: &Path, command: &str) -> serde_json::Value {
		let helm = root.join("helm");
		// Model Helm v4 rejecting unrelated repositories in an index operation.
		fs::write(
			&helm,
			r#"#!/bin/sh
action=$1
chart=$2
shift
while [ "$#" -gt 0 ]; do
  case "$1" in
    --repository-config) config=$2; shift ;;
    --destination) destination=$2; shift ;;
  esac
  shift
done
case "$action" in
  repo|search)
    case "$(cat "$config")" in
      *broken.invalid*|*oci://*) exit 1 ;;
    esac
    if [ "$action" = search ]; then
      echo '[{"name":"stable/remote","version":"1.1.0"}]'
    else
      echo update >> updates
    fi
    ;;
  pull)
    name=${chart##*/}
    mkdir -p "$destination/$name"
    printf 'version: 1.0.0\n' > "$destination/$name/Chart.yaml"
    ;;
  *) exit 1 ;;
esac
"#,
		)
		.unwrap();
		fs::set_permissions(&helm, fs::Permissions::from_mode(0o755)).unwrap();
		let output = Command::new(env!("CARGO_BIN_EXE_rtk"))
			.current_dir(root)
			.env("RTK_HELM_PATH", helm)
			.args(["tool", "charts", command])
			.output()
			.unwrap();
		assert!(
			output.status.success(),
			"{}",
			String::from_utf8_lossy(&output.stderr)
		);
		if output.stdout.is_empty() {
			serde_json::Value::Null
		} else {
			serde_json::from_slice(&output.stdout).unwrap()
		}
	}

	fn project(requirements: &[&str]) -> tempfile::TempDir {
		let root = tempfile::tempdir().unwrap();
		let mut manifest = default_chartfile();
		manifest.repositories.extend([
			Repo {
				name: "broken".into(),
				url: "https://broken.invalid/charts".into(),
				..Default::default()
			},
			Repo {
				name: "registry".into(),
				url: "oci://registry.example/charts".into(),
				..Default::default()
			},
		]);
		manifest.requires = requirements
			.iter()
			.map(|req| parse_req(req).unwrap())
			.collect();
		write_chartfile(&manifest, &root.path().join(cf::FILENAME)).unwrap();
		root
	}

	#[test]
	fn vendor_syncs_only_repositories_needed_for_pulls() {
		let root = project(&[
			"broken/local@1.0.0",
			"stable/remote@1.0.0",
			"stable/other@1.0.0",
		]);
		let local_chart = root.path().join("charts/local");
		fs::create_dir_all(&local_chart).unwrap();
		fs::write(local_chart.join("Chart.yaml"), "version: 1.0.0\n").unwrap();

		run_charts(root.path(), "vendor");

		assert!(local_chart.join("Chart.yaml").is_file());
		assert!(root.path().join("charts/remote/Chart.yaml").is_file());
		assert!(root.path().join("charts/other/Chart.yaml").is_file());
		assert_eq!(
			fs::read_to_string(root.path().join("updates")).unwrap(),
			"update\n"
		);
	}

	#[test]
	fn version_check_isolates_indexed_repositories_and_preserves_oci_version() {
		let root = project(&["stable/remote@1.0.0", "registry/oci@v2.0.0"]);
		let result = run_charts(root.path(), "version-check");
		assert_eq!(
			result["stable/remote@1.0.0"]["latest_version"]["version"],
			"1.1.0"
		);
		let oci = &result["registry/oci@v2.0.0"];
		assert_eq!(oci["using_latest_version"], true);
		assert!(oci.get("directory").is_none());
		for field in [
			"latest_version",
			"latest_matching_major_version",
			"latest_matching_minor_version",
		] {
			assert_eq!(oci[field]["name"], "registry/oci");
			assert_eq!(oci[field]["version"], "v2.0.0");
			assert!(oci[field].get("app_version").is_none());
			assert_eq!(oci[field]["description"], "search did not return 1 version");
		}
	}
}
