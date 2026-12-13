use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Command;
use stressforge::{AgentKind, Fault, Operation, Scenario};

fn scenario(id: &str, agent: AgentKind, fault: Option<Fault>) -> Scenario {
    Scenario {
        id: id.to_owned(),
        seed: 10,
        agent,
        operation: Operation::Charge,
        fault,
        retry_limit: 2,
        invariants: None,
    }
}

fn reports(directory: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let old = vec![
        scenario("regression", AgentKind::Safe, None),
        scenario("fixed", AgentKind::FalseSuccess, Some(Fault::Timeout)),
        scenario(
            "still-failing",
            AgentKind::Naive,
            Some(Fault::DisconnectAfterCommit),
        ),
        scenario("removed", AgentKind::Safe, None),
    ];
    let new = vec![
        scenario("regression", AgentKind::FalseSuccess, Some(Fault::Timeout)),
        scenario("fixed", AgentKind::Safe, None),
        scenario(
            "still-failing",
            AgentKind::Naive,
            Some(Fault::DisconnectAfterCommit),
        ),
        scenario("added", AgentKind::Safe, None),
    ];
    let old_report = stressforge::run_campaign_scenarios(old, &directory.join("old")).unwrap();
    let new_report = stressforge::run_campaign_scenarios(new, &directory.join("new")).unwrap();
    (old_report.json_path, new_report.json_path)
}

#[test]
fn comparison_classifies_changes_deterministically_by_stable_id() {
    let directory = tempfile::tempdir().unwrap();
    let (old_path, new_path) = reports(directory.path());
    let old = stressforge::compare::read_campaign_report(&old_path).unwrap();
    let new = stressforge::compare::read_campaign_report(&new_path).unwrap();
    let first = stressforge::compare::compare_reports(&old, &new);
    let second = stressforge::compare::compare_reports(&old, &new);
    assert_eq!(first, second);
    assert_eq!(first.json().unwrap(), second.json().unwrap());
    assert_eq!(first.newly_failing[0].id, "regression");
    assert_eq!(first.newly_fixed[0].id, "fixed");
    assert_eq!(first.still_failing[0].id, "still-failing");
    assert_eq!(
        first
            .definition_changed
            .iter()
            .map(|change| change.id.as_str())
            .collect::<Vec<_>>(),
        ["fixed", "regression"]
    );
    assert_eq!(first.added, ["added"]);
    assert_eq!(first.removed, ["removed"]);
    assert!(first.newly_failing[0]
        .new_failure_classes
        .contains(&stressforge::FailureClass::FalseSuccess));
    let human = first.human_summary();
    assert!(human.contains("newly_failing=1"));
    assert!(human.contains("definition_changed=2"));
    assert!(human.contains("regression=regression"));
}

#[test]
fn report_reader_accepts_three_class_report_maps() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/campaign-report-three-class-v1.json");
    let report = stressforge::compare::read_campaign_report(&path).unwrap();
    assert_eq!(report.failure_classes.len(), 3);
    let comparison = stressforge::compare::compare_reports(&report, &report);
    assert!(!comparison.has_regressions());
    assert!(comparison.definition_changed.is_empty());
}

#[test]
fn compare_json_treats_null_and_explicit_default_invariants_as_equal() {
    let directory = tempfile::tempdir().unwrap();
    let default_scenario = scenario("same-definition", AgentKind::Safe, None);
    let old = stressforge::run_campaign_scenarios(
        vec![default_scenario.clone()],
        &directory.path().join("old-defaults"),
    )
    .unwrap()
    .json_path;
    let mut explicit_scenario = default_scenario;
    explicit_scenario.invariants = Some(stressforge::FailureClass::DEFAULT.to_vec());
    let new = stressforge::run_campaign_scenarios(
        vec![explicit_scenario],
        &directory.path().join("new-defaults"),
    )
    .unwrap()
    .json_path;
    let output = Command::new(env!("CARGO_BIN_EXE_stressforge"))
        .arg("compare")
        .arg(old)
        .arg(new)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let comparison: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(comparison["definition_changed"], serde_json::json!([]));
}

#[test]
fn compare_cli_uses_exit_three_for_regressions_and_zero_for_clean_comparisons() {
    let directory = tempfile::tempdir().unwrap();
    let (old, new) = reports(directory.path());
    let binary = env!("CARGO_BIN_EXE_stressforge");
    let regression = Command::new(binary)
        .arg("compare")
        .arg(&old)
        .arg(&new)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(regression.status.code(), Some(3));
    let json: Value = serde_json::from_slice(&regression.stdout).unwrap();
    assert_eq!(json["format"], "stressforge-report-comparison");
    assert_eq!(json["newly_failing"][0]["id"], "regression");
    assert_eq!(
        json["definition_changed"]
            .as_array()
            .unwrap()
            .iter()
            .map(|change| change["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["fixed", "regression"]
    );
    let clean = Command::new(binary)
        .arg("compare")
        .arg(&new)
        .arg(&new)
        .output()
        .unwrap();
    assert_eq!(clean.status.code(), Some(0));
    assert!(String::from_utf8(clean.stdout)
        .unwrap()
        .contains("newly_failing=0"));
    let usage = Command::new(binary)
        .arg("compare")
        .arg(old)
        .output()
        .unwrap();
    assert_eq!(usage.status.code(), Some(2));
}

#[test]
fn report_reader_rejects_duplicates_malformed_counts_and_unknown_fields() {
    let directory = tempfile::tempdir().unwrap();
    let (_, new) = reports(directory.path());
    let original: Value = serde_json::from_slice(&fs::read(&new).unwrap()).unwrap();
    let mut cases = Vec::new();
    let mut duplicate = original.clone();
    let first = duplicate["results"][0].clone();
    duplicate["results"].as_array_mut().unwrap().push(first);
    duplicate["scenarios"] = Value::from(5);
    duplicate["failed"] = Value::from(3);
    cases.push(duplicate);
    let mut counts = original.clone();
    counts["passed"] = Value::from(99);
    cases.push(counts);
    let mut unknown = original.clone();
    unknown["unexpected"] = Value::Bool(true);
    cases.push(unknown);
    let mut hash = original.clone();
    hash["results"][0]["trace_sha256"] = Value::String("bad".to_owned());
    cases.push(hash);
    let mut classes = original.clone();
    classes["failure_classes"]["duplicate_side_effect"] = Value::from(99);
    cases.push(classes);
    let mut agents = original.clone();
    agents["agents"] = serde_json::json!({});
    cases.push(agents);
    let mut missing_selected = original.clone();
    missing_selected["failure_classes"]
        .as_object_mut()
        .unwrap()
        .remove("duplicate_side_effect");
    cases.push(missing_selected);
    let mut null_selected = original.clone();
    null_selected["failure_classes"]["retry_limit_violation"] = Value::Null;
    cases.push(null_selected);
    let mut numeric_unselected = original.clone();
    numeric_unselected["failure_classes"]["amount_mismatch"] = Value::from(0);
    cases.push(numeric_unselected);
    let mut reproduction = original.clone();
    reproduction["results"][0]["reproduction"] = Value::String("../escape".to_owned());
    cases.push(reproduction);
    let path = directory.path().join("malformed-report.json");
    for case in cases {
        fs::write(&path, serde_json::to_vec(&case).unwrap()).unwrap();
        assert!(stressforge::compare::read_campaign_report(&path).is_err());
        let output = Command::new(env!("CARGO_BIN_EXE_stressforge"))
            .arg("compare")
            .arg(&path)
            .arg(&new)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
    }
    fs::write(&path, vec![b'x'; 16 * 1024 * 1024 + 1]).unwrap();
    assert!(stressforge::compare::read_campaign_report(&path).is_err());
}

#[test]
fn compare_markdown_is_deterministic_and_escapes_scenario_ids() {
    let directory = tempfile::tempdir().unwrap();
    let (old_path, new_path) = reports(directory.path());
    let old = stressforge::compare::read_campaign_report(&old_path).unwrap();
    let new = stressforge::compare::read_campaign_report(&new_path).unwrap();
    let comparison = stressforge::compare::compare_reports(&old, &new);
    let markdown = comparison.markdown();
    assert_eq!(markdown, comparison.markdown());
    assert!(markdown.starts_with("# Stressforge campaign comparison\n"));
    assert!(markdown.contains("| newly failing | regression |"));
    assert!(markdown.contains("| removed | removed |"));
    let output = Command::new(env!("CARGO_BIN_EXE_stressforge"))
        .args(["compare"])
        .arg(&old_path)
        .arg(&new_path)
        .arg("--markdown")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(String::from_utf8(output.stdout).unwrap(), markdown);

    let unsafe_id = scenario("<b>|unsafe", AgentKind::Safe, None);
    let report =
        stressforge::run_campaign_scenarios(vec![unsafe_id], &directory.path().join("unsafe-id"))
            .unwrap();
    let report = stressforge::compare::read_campaign_report(&report.json_path).unwrap();
    let other = stressforge::run_campaign_scenarios(
        vec![scenario("other", AgentKind::Safe, None)],
        &directory.path().join("other-id"),
    )
    .unwrap();
    let other = stressforge::compare::read_campaign_report(&other.json_path).unwrap();
    let escaped = stressforge::compare::compare_reports(&report, &other).markdown();
    assert!(!escaped.contains("<b>"));
    assert!(escaped.contains("&lt;b&gt;\\|unsafe"));

    let mut hostile = stressforge::compare::compare_reports(&report, &other);
    hostile.added = [
        r"a\|b",
        "@user",
        "[x](url)",
        "![](url)",
        "`code` *emphasis* _emphasis_",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    let escaped = hostile.markdown();
    for expected in [
        r"a\\\|b",
        r"\@user",
        r"\[x\]\(url\)",
        r"\!\[\]\(url\)",
        r"\`code\` \*emphasis\* \_emphasis\_",
    ] {
        assert!(
            escaped.contains(expected),
            "missing escaped ID {expected:?}"
        );
    }
}

#[test]
fn compare_removed_and_changed_gates_are_independent() {
    let directory = tempfile::tempdir().unwrap();
    let same = scenario("same", AgentKind::Safe, None);
    let old = stressforge::run_campaign_scenarios(
        vec![
            same.clone(),
            scenario("removed-only", AgentKind::Safe, None),
        ],
        &directory.path().join("old-removed"),
    )
    .unwrap()
    .json_path;
    let new = stressforge::run_campaign_scenarios(
        vec![same.clone()],
        &directory.path().join("new-removed"),
    )
    .unwrap()
    .json_path;
    let binary = env!("CARGO_BIN_EXE_stressforge");
    for arguments in [vec![], vec!["--fail-on-changed"]] {
        let output = Command::new(binary)
            .arg("compare")
            .arg(&old)
            .arg(&new)
            .args(arguments)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0), "{output:?}");
    }
    let removed = Command::new(binary)
        .arg("compare")
        .arg(&old)
        .arg(&new)
        .arg("--fail-on-removed")
        .output()
        .unwrap();
    assert_eq!(removed.status.code(), Some(3));

    let changed_old =
        stressforge::run_campaign_scenarios(vec![same], &directory.path().join("old-changed"))
            .unwrap()
            .json_path;
    let changed_new = stressforge::run_campaign_scenarios(
        vec![scenario("same", AgentKind::Naive, None)],
        &directory.path().join("new-changed"),
    )
    .unwrap()
    .json_path;
    let changed = Command::new(binary)
        .arg("compare")
        .arg(changed_old)
        .arg(changed_new)
        .arg("--fail-on-changed")
        .output()
        .unwrap();
    assert_eq!(changed.status.code(), Some(3));
}
