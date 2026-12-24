use serde_json::Value;

#[test]
fn ci_pins_actions_and_keeps_candidate_jobs_read_only() {
    let workflow: Value =
        serde_saphyr::from_str(include_str!("../.github/workflows/ci.yml")).unwrap();
    assert_eq!(
        workflow["permissions"],
        serde_json::json!({"contents": "read"})
    );
    let jobs = workflow["jobs"].as_object().unwrap();
    for name in [
        "workflow", "check", "frontend", "platform", "msrv", "security",
    ] {
        assert!(jobs.contains_key(name), "missing CI job: {name}");
    }
    for (name, job) in jobs {
        assert!(
            job.get("permissions").is_none(),
            "unexpected job permissions: {name}"
        );
        assert!(job["timeout-minutes"].as_u64().is_some());
        for step in job["steps"].as_array().unwrap() {
            if let Some(action) = step["uses"].as_str() {
                let (_, revision) = action.split_once('@').expect("action revision");
                assert_eq!(revision.len(), 40, "unpinned action: {action}");
                assert!(revision.bytes().all(|byte| byte.is_ascii_hexdigit()));
                if action.starts_with("actions/checkout@") {
                    assert_eq!(step["with"]["persist-credentials"], false);
                }
            }
        }
    }
}

#[test]
fn native_artifacts_use_read_only_hosts_and_non_cached_distribution_paths() {
    let workflow: Value =
        serde_saphyr::from_str(include_str!("../.github/workflows/artifacts.yml")).unwrap();
    assert_eq!(
        workflow["permissions"],
        serde_json::json!({"contents": "read"})
    );
    let job = &workflow["jobs"]["build"];
    assert!(job.get("permissions").is_none());
    assert_eq!(job["strategy"]["fail-fast"], false);
    assert_eq!(
        job["strategy"]["matrix"]["include"],
        serde_json::json!([
            {"runner": "ubuntu-24.04", "target": "x86_64-unknown-linux-gnu"},
            {"runner": "macos-15", "target": "aarch64-apple-darwin"}
        ])
    );
    assert!(job["env"]["PREVIEW"]
        .as_str()
        .unwrap()
        .contains("workflow_dispatch"));
    let triggers: Vec<&str> = include_str!("../.github/workflows/artifacts.yml")
        .lines()
        .skip_while(|line| *line != "on:")
        .skip(1)
        .take_while(|line| line.is_empty() || line.starts_with(' '))
        .filter_map(|line| line.strip_prefix("  "))
        .filter(|line| !line.starts_with(' '))
        .map(|line| line.trim_end_matches(':'))
        .collect();
    assert_eq!(
        triggers,
        ["workflow_dispatch", "workflow_call"],
        "ordinary pull requests must not build packages"
    );
    let steps = job["steps"].as_array().unwrap();
    for step in steps {
        if let Some(action) = step["uses"].as_str() {
            let (_, revision) = action.split_once('@').expect("action revision");
            assert_eq!(revision.len(), 40, "unpinned action: {action}");
            assert!(revision.bytes().all(|byte| byte.is_ascii_hexdigit()));
            if action.starts_with("actions/checkout@") {
                assert_eq!(step["with"]["persist-credentials"], false);
                assert_eq!(step["with"]["ref"], "${{ env.EXPECTED_COMMIT }}");
            }
        }
    }
    let upload = steps
        .iter()
        .find(|step| {
            step["uses"]
                .as_str()
                .is_some_and(|name| name.starts_with("actions/upload-artifact@"))
        })
        .unwrap();
    assert_eq!(
        upload["with"]["path"],
        "${{ runner.temp }}/release-artifacts/*.tar.gz"
    );
    assert_eq!(upload["with"]["if-no-files-found"], "error");
    let recipe = steps
        .iter()
        .find_map(|step| {
            step["run"]
                .as_str()
                .filter(|script| script.contains("scripts/build_release.py"))
        })
        .unwrap();
    assert!(recipe.contains("$RUNNER_TEMP/release-artifacts"));
    assert!(recipe.contains("$EXPECTED_COMMIT"));
}

#[test]
fn automatic_reruns_use_trusted_code_and_cannot_write_anything_else() {
    let source = include_str!("../.github/workflows/rerun.yml");
    let workflow: Value = serde_saphyr::from_str(source).unwrap();
    assert_eq!(
        workflow["on"],
        serde_json::json!({
            "workflow_run": {"workflows": ["CI", "Release"], "types": ["completed"]}
        })
    );
    assert!(include_str!("../.github/workflows/ci.yml").starts_with("name: CI\n"));
    assert!(include_str!("../.github/workflows/release.yml").starts_with("name: Release\n"));
    assert_eq!(workflow["permissions"], serde_json::json!({}));
    assert_eq!(workflow["jobs"].as_object().unwrap().len(), 1);
    let job = &workflow["jobs"]["rerun"];
    assert_eq!(
        job["permissions"],
        serde_json::json!({
            "actions": "write",
            "checks": "read",
            "contents": "read",
            "pull-requests": "read"
        })
    );
    assert_eq!(
        job["if"],
        "github.repository == 'IamK77/Lattice' && github.event.workflow_run.conclusion == 'failure'"
    );
    assert_eq!(
        workflow["concurrency"],
        serde_json::json!({
            "group": "rerun-${{ github.event.workflow_run.id }}",
            "cancel-in-progress": false
        })
    );
    let steps = job["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 3);
    for step in steps {
        if let Some(action) = step["uses"].as_str() {
            let (_, revision) = action.split_once('@').expect("action revision");
            assert_eq!(revision.len(), 40, "unpinned action: {action}");
            assert!(revision.bytes().all(|byte| byte.is_ascii_hexdigit()));
        }
    }
    // No ref, repository or path: the checkout is the default branch.
    assert_eq!(
        steps[0]["with"],
        serde_json::json!({"persist-credentials": false})
    );
    assert_eq!(
        steps[2]["env"],
        serde_json::json!({"GITHUB_TOKEN": "${{ github.token }}"})
    );
    assert_eq!(steps[2]["run"], "python3 scripts/rerun_unassigned.py");
}

#[test]
fn publication_separates_preview_authority_and_retains_proof_before_mutating_releases() {
    let preparation: Value =
        serde_saphyr::from_str(include_str!("../.github/workflows/prepare-release.yml")).unwrap();
    assert_eq!(
        preparation["jobs"]["prepare"]["if"],
        "github.ref == 'refs/heads/main'"
    );
    let preparation_source = include_str!("../.github/workflows/prepare-release.yml");
    assert!(!preparation_source.contains("push:") && !preparation_source.contains("pull_request:"));
    let workflow: Value =
        serde_saphyr::from_str(include_str!("../.github/workflows/release.yml")).unwrap();
    assert_eq!(workflow["permissions"], serde_json::json!({}));
    let jobs = &workflow["jobs"];
    assert_eq!(jobs["preview"]["permissions"]["contents"], "read");
    assert_eq!(jobs["publish"]["permissions"]["contents"], "write");
    assert_eq!(
        jobs["build"]["permissions"],
        serde_json::json!({"contents": "read"})
    );
    assert!(jobs["identity"]["if"]
        .as_str()
        .unwrap()
        .contains("RELEASE_AUTOMATION_ENABLED"));
    assert!(jobs["build"]["if"]
        .as_str()
        .unwrap()
        .contains("retained_id == ''"));
    for name in ["identity", "preview", "publish"] {
        let job = &jobs[name];
        assert_eq!(job["runs-on"], "ubuntu-24.04");
        for step in job["steps"].as_array().unwrap() {
            if let Some(action) = step["uses"].as_str() {
                let (_, revision) = action.split_once('@').unwrap();
                assert_eq!(revision.len(), 40);
                assert!(revision.bytes().all(|byte| byte.is_ascii_hexdigit()));
                if action.starts_with("actions/checkout@") {
                    assert_eq!(step["with"]["persist-credentials"], false);
                }
            }
        }
    }
    let steps = jobs["publish"]["steps"].as_array().unwrap();
    let position = |needle: &str| {
        steps
            .iter()
            .position(|step| step["run"].as_str().is_some_and(|run| run.contains(needle)))
            .unwrap()
    };
    let retained = steps
        .iter()
        .position(|step| {
            step["with"]["name"]
                .as_str()
                .is_some_and(|name| name.starts_with("sealed-release-"))
        })
        .unwrap();
    assert!(position("publish_release.py verify") < retained);
    assert!(retained < position("publish_release.py finalize"));
    assert_eq!(steps[retained]["with"]["overwrite"], false);
    assert!(steps
        .iter()
        .any(|step| step["with"]["artifact-ids"].as_str()
            == Some("${{ steps.retained.outputs.retained_id }}")));
    for name in ["preview", "publish"] {
        for step in jobs[name]["steps"].as_array().unwrap() {
            if let Some(run) = step["run"].as_str() {
                assert!(!run.contains("build_release.py") && !run.contains("cargo "));
            }
        }
    }
}

#[test]
fn main_is_the_only_long_lived_branch() {
    let release: Value =
        serde_saphyr::from_str(include_str!("../.github/workflows/release.yml")).unwrap();
    assert!(release["jobs"].get("sync").is_none());
    let ci_source = include_str!("../.github/workflows/ci.yml");
    assert!(ci_source.contains("    branches: [main]\n"));
    for source in [
        ci_source,
        include_str!("../.github/workflows/release.yml"),
        include_str!("../.github/workflows/prepare-release.yml"),
        include_str!("../.github/dependabot.yml"),
    ] {
        let words: Vec<&str> = source.split(|c: char| !c.is_ascii_alphanumeric()).collect();
        assert!(!words.contains(&"develop"));
        assert!(!words.contains(&"hotfix"));
    }
}

#[test]
fn msrv_job_uses_the_declared_rust_version() {
    let declared = include_str!("../Cargo.toml")
        .lines()
        .find_map(|line| line.strip_prefix("rust-version = \""))
        .and_then(|rest| rest.strip_suffix('"'))
        .expect("Cargo.toml declares rust-version");
    assert_eq!(
        declared.split('.').count(),
        2,
        "rust-version is major.minor"
    );
    let ci: Value = serde_saphyr::from_str(include_str!("../.github/workflows/ci.yml")).unwrap();
    let steps = ci["jobs"]["msrv"]["steps"].as_array().unwrap();
    let read = steps
        .iter()
        .position(|step| step["id"] == "msrv")
        .expect("msrv job reads Cargo.toml");
    assert!(steps[read]["run"]
        .as_str()
        .unwrap()
        .contains("rust-version"));
    let toolchain = steps
        .iter()
        .position(|step| {
            step["uses"]
                .as_str()
                .is_some_and(|action| action.starts_with("dtolnay/rust-toolchain@"))
        })
        .unwrap();
    assert!(read < toolchain);
    assert_eq!(
        steps[toolchain]["with"]["toolchain"],
        "${{ steps.msrv.outputs.version }}"
    );
}

#[test]
fn the_frontend_check_runs_the_daemon_client_without_a_package_manager() {
    let ci: Value = serde_saphyr::from_str(include_str!("../.github/workflows/ci.yml")).unwrap();
    // Branch protection requires this check by name.
    let commands: Vec<&str> = ci["jobs"]["frontend"]["steps"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|step| step["run"].as_str())
        .collect();
    let commands = commands.join("\n");
    for expected in [
        "node --test scripts/daemon-client/",
        "node scripts/daemon-client/smoke.mjs \"$socket\"",
        "node scripts/daemon-client/smoke.mjs --send-after-idle \"$socket\"",
        "scripts/rehearse_runtime.py",
    ] {
        assert!(commands.contains(expected), "missing: {expected}");
    }
    assert!(!commands.contains("npm"));
}

#[test]
fn dependency_updates_target_main_with_bounded_monthly_groups() {
    let config: Value = serde_saphyr::from_str(include_str!("../.github/dependabot.yml")).unwrap();
    assert_eq!(config["version"], 2);
    let updates = config["updates"].as_array().unwrap();
    assert_eq!(updates.len(), 2);
    for update in updates {
        assert_eq!(update["target-branch"], "main");
        assert_eq!(update["schedule"]["interval"], "monthly");
        assert!(update["open-pull-requests-limit"].as_u64().unwrap() <= 5);
        assert!(update["groups"].is_object());
    }
}
