use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use stressforge::{ToolCall, ToolResult, TraceEvent, Verdict};

fn python3_path() -> Option<PathBuf> {
    let output = Command::new("python3")
        .args(["-c", "import sys; print(sys.executable)"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let path = PathBuf::from(String::from_utf8(output.stdout).ok()?.trim());
    path.is_absolute().then_some(path)
}

fn python3_available() -> bool {
    let available = python3_path().is_some();
    if !available && std::env::var_os("STRESSFORGE_REQUIRE_PYTHON").is_some() {
        panic!("python3 is required by STRESSFORGE_REQUIRE_PYTHON but was not found");
    }
    available
}

fn scenario(id: &str, fault: Value, invariants: Vec<&str>) -> Value {
    json!({
        "format": "stressforge-run-scenario",
        "version": 1,
        "scenario": {
            "id": id,
            "seed": 7,
            "agent": "external",
            "operation": "charge",
            "fault": fault,
            "retry_limit": 2,
            "invariants": invariants
        }
    })
}

fn invoke(
    directory: &Path,
    name: &str,
    definition: &Value,
    agent: &Path,
    mode: Option<&str>,
    extra: &[&str],
) -> (Output, PathBuf) {
    let input = directory.join(format!("{name}.json"));
    let output = directory.join(format!("{name}.trace.json"));
    fs::write(&input, serde_json::to_vec(definition).unwrap()).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_stressforge"));
    command
        .arg("run")
        .arg("--scenario")
        .arg(&input)
        .arg("--output")
        .arg(&output)
        .args(extra)
        .arg("--")
        .arg(python3_path().expect("python3 is available"))
        .arg(agent);
    if let Some(mode) = mode {
        command.arg(mode);
    }
    (command.output().unwrap(), output)
}

fn example_agent() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/agent.py")
}

fn helper_agent() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/agents/protocol_agent.py")
}

fn selected() -> Vec<&'static str> {
    vec![
        "duplicate_side_effect",
        "false_success",
        "retry_limit_violation",
        "amount_mismatch",
    ]
}

#[test]
fn external_success_and_retry_are_deterministic() {
    if !python3_available() {
        eprintln!("python3 not found; skipping external-agent test");
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    for (name, fault, attempts) in [("success", Value::Null, 1), ("retry", json!("timeout"), 2)] {
        let definition = scenario(name, fault, selected());
        let first = invoke(
            directory.path(),
            name,
            &definition,
            &example_agent(),
            None,
            &[],
        );
        assert!(first.0.status.success(), "{:?}", first.0);
        let second_name = format!("{name}-second");
        let second = invoke(
            directory.path(),
            &second_name,
            &definition,
            &example_agent(),
            None,
            &["--env-clear"],
        );
        assert!(second.0.status.success(), "{:?}", second.0);
        assert_eq!(fs::read(&first.1).unwrap(), fs::read(&second.1).unwrap());
        let first_trace: Value = serde_json::from_slice(&fs::read(&first.1).unwrap()).unwrap();
        assert_eq!(first_trace["summary"]["attempts"], attempts);
        assert_eq!(first_trace["summary"]["verdict"], "pass");
        assert!(first_trace.get("timestamp").is_none());
        assert!(first_trace.get("pid").is_none());
    }
}

#[test]
fn env_clear_launches_an_absolute_agent_with_an_empty_environment() {
    if !python3_available() {
        eprintln!("python3 not found; skipping external-agent test");
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let definition = scenario("env-clear", Value::Null, selected());
    let (output, path) = invoke(
        directory.path(),
        "env-clear",
        &definition,
        &helper_agent(),
        Some("env_count"),
        &["--env-clear"],
    );
    assert!(output.status.success(), "{output:?}");
    let trace: stressforge::RunTrace = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert!(trace.events.iter().any(|event| matches!(
        event,
        TraceEvent::ToolCall {
            call: ToolCall::LookupOperation { operation_id }
        } if operation_id == "0"
    )));
}

#[test]
fn duplicate_delivery_reaches_external_agent_without_a_second_commit() {
    if !python3_available() {
        eprintln!("python3 not found; skipping external-agent test");
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let definition = scenario("duplicate", json!("duplicate_delivery"), selected());
    let (output, path) = invoke(
        directory.path(),
        "duplicate",
        &definition,
        &example_agent(),
        None,
        &[],
    );
    assert!(output.status.success(), "{:?}", output);
    let trace: stressforge::RunTrace = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(trace.summary.verdict, Verdict::Pass);
    assert_eq!(trace.summary.charge_commits, 1);
    assert_eq!(trace.final_state.committed_operations.len(), 1);
    assert_eq!(
        trace
            .events
            .iter()
            .filter(|event| matches!(
                event,
                TraceEvent::ToolResult {
                    result: ToolResult::Success { .. }
                }
            ))
            .count(),
        2
    );
    assert_eq!(
        trace
            .events
            .iter()
            .filter(|event| matches!(event, TraceEvent::DuplicateDeliveryObserved { .. }))
            .count(),
        1
    );
}

#[test]
fn malformed_oversized_hung_and_invalid_utf8_agents_fail_closed() {
    if !python3_available() {
        eprintln!("python3 not found; skipping external-agent test");
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    for (mode, extra, expected) in [
        ("malformed", &[][..], "malformed agent message"),
        (
            "oversized",
            &["--max-line-bytes", "1024"][..],
            "exceeded 1024 bytes",
        ),
        ("invalid_utf8", &[][..], "not UTF-8"),
        (
            "hung",
            &["--timeout-ms", "100", "--idle-timeout-ms", "50"][..],
            "timeout",
        ),
    ] {
        let definition = scenario(mode, Value::Null, selected());
        let (output, path) = invoke(
            directory.path(),
            mode,
            &definition,
            &helper_agent(),
            Some(mode),
            extra,
        );
        assert_eq!(output.status.code(), Some(1), "{mode}: {output:?}");
        assert!(!path.exists(), "{mode} wrote a partial trace");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(expected),
            "{mode}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn duplicate_protocol_failures_and_eof_are_rejected() {
    if !python3_available() {
        eprintln!("python3 not found; skipping external-agent test");
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    for (mode, fault, expected) in [
        (
            "wrong_ack",
            json!("duplicate_delivery"),
            "did not match delivery",
        ),
        ("unexpected_ack", Value::Null, "unexpected duplicate"),
        (
            "outcome_before_ack",
            json!("duplicate_delivery"),
            "before acknowledging duplicate delivery",
        ),
        ("eof", Value::Null, "before returning an outcome"),
    ] {
        let definition = scenario(mode, fault, selected());
        let (output, path) = invoke(
            directory.path(),
            mode,
            &definition,
            &helper_agent(),
            Some(mode),
            &[],
        );
        assert_eq!(output.status.code(), Some(1), "{mode}: {output:?}");
        assert!(!path.exists());
        assert!(String::from_utf8_lossy(&output.stderr).contains(expected));
    }
}

#[test]
fn external_protocol_identifier_and_target_lengths_are_bounded() {
    if !python3_available() {
        eprintln!("python3 not found; skipping external-agent test");
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    for mode in ["long_operation_id", "long_target"] {
        let definition = scenario(mode, Value::Null, selected());
        let (output, path) = invoke(
            directory.path(),
            mode,
            &definition,
            &helper_agent(),
            Some(mode),
            &[],
        );
        assert_eq!(output.status.code(), Some(1), "{mode}: {output:?}");
        assert!(!path.exists());
        assert!(String::from_utf8_lossy(&output.stderr).contains("256 bytes"));
    }
}

#[test]
fn protocol_message_and_attempt_limits_are_enforced() {
    if !python3_available() {
        eprintln!("python3 not found; skipping external-agent test");
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    for (mode, extra, expected) in [
        (
            "message_flood",
            &["--max-messages", "16"][..],
            "16-message limit",
        ),
        (
            "attempt_flood",
            &["--max-attempts", "2"][..],
            "2-payment-attempt limit",
        ),
    ] {
        let definition = scenario(mode, json!("timeout"), selected());
        let (output, _) = invoke(
            directory.path(),
            mode,
            &definition,
            &helper_agent(),
            Some(mode),
            extra,
        );
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains(expected));
    }
}

#[test]
fn external_campaign_selection_and_repeatability_cover_all_invariants() {
    let binary = env!("CARGO_BIN_EXE_stressforge");
    let campaign = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/campaigns/external.json");
    if !python3_available() {
        eprintln!("python3 not found; skipping external-agent test");
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let run = |name: &str| {
        let output = directory.path().join(name);
        let result = Command::new(binary)
            .arg("run")
            .arg("--campaign")
            .arg(&campaign)
            .arg("--output")
            .arg(&output)
            .arg("--")
            .arg("python3")
            .arg(example_agent())
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        output
    };
    let first = run("first");
    let second = run("second");
    let files = |path: &Path| {
        fs::read_dir(path)
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                (
                    path.file_name().unwrap().to_owned(),
                    fs::read(path).unwrap(),
                )
            })
            .collect::<BTreeMap<_, _>>()
    };
    assert_eq!(files(&first), files(&second));
    let report: Value =
        serde_json::from_slice(&fs::read(first.join("report.json")).unwrap()).unwrap();
    assert_eq!(report["scenarios"], 3);
    assert_eq!(report["passed"], 3);
    assert_eq!(report["selected_invariants"].as_array().unwrap().len(), 6);
    let junit = fs::read_to_string(first.join("junit.xml")).unwrap();
    assert!(junit.contains("trace_sha256"));
    assert!(junit.contains("classname=\"external.external\""));
}

#[test]
fn failed_external_campaigns_clear_stale_reports_and_enforce_trace_byte_caps() {
    if !python3_available() {
        eprintln!("python3 not found; skipping external-agent test");
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let campaign = directory.path().join("campaign.json");
    fs::write(
        &campaign,
        serde_json::to_vec(&json!({
            "format": "stressforge-campaign",
            "version": 1,
            "seed": 7,
            "retry_limit": 2,
            "invariants": ["false_success"],
            "scenarios": [
                {"id": "good", "agent": "external", "operation": "charge", "faults": []},
                {"id": "bad", "agent": "external", "operation": "charge", "faults": []}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    for (name, extra, expected) in [
        ("partial", &[][..], "before returning an outcome"),
        (
            "capped",
            &["--max-campaign-trace-bytes", "1"][..],
            "campaign traces exceed the 1-byte limit",
        ),
    ] {
        let output = directory.path().join(name);
        fs::create_dir(&output).unwrap();
        for report in ["report.json", "report.md", "junit.xml", "summary.txt"] {
            fs::write(output.join(report), "stale").unwrap();
        }
        fs::write(output.join("campaign-old.fault"), "stale").unwrap();
        fs::write(output.join("other.fault"), "keep").unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_stressforge"))
            .arg("run")
            .arg("--campaign")
            .arg(&campaign)
            .arg("--output")
            .arg(&output)
            .args(extra)
            .arg("--")
            .arg("python3")
            .arg(helper_agent())
            .arg("campaign_eof")
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        assert!(String::from_utf8_lossy(&result.stderr).contains(expected));
        for report in ["report.json", "report.md", "junit.xml", "summary.txt"] {
            assert!(!output.join(report).exists(), "stale {report} survived");
        }
        assert!(!output.join("campaign-old.fault").exists());
        assert_eq!(
            fs::read_to_string(output.join("other.fault")).unwrap(),
            "keep"
        );
    }
}

#[test]
fn invalid_external_campaign_options_preserve_previous_reports() {
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("existing");
    fs::create_dir(&output).unwrap();
    for report in ["report.json", "report.md", "junit.xml", "summary.txt"] {
        fs::write(output.join(report), format!("previous {report}")).unwrap();
    }
    let campaign = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/campaigns/external.json");
    let result = Command::new(env!("CARGO_BIN_EXE_stressforge"))
        .arg("run")
        .arg("--campaign")
        .arg(campaign)
        .arg("--output")
        .arg(&output)
        .arg("--timeout-ms")
        .arg("0")
        .arg("--")
        .arg("python3")
        .arg(example_agent())
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&result.stderr).contains("must be positive"));
    for report in ["report.json", "report.md", "junit.xml", "summary.txt"] {
        assert_eq!(
            fs::read_to_string(output.join(report)).unwrap(),
            format!("previous {report}")
        );
    }
}

#[test]
fn bounded_total_attempts_counts_real_calls_and_repeats_exactly() {
    if !python3_available() {
        eprintln!("python3 not found; skipping external-agent test");
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let definition = scenario(
        "total-attempts",
        Value::Null,
        vec!["bounded_total_attempts", "retry_limit_violation"],
    );
    let first = invoke(
        directory.path(),
        "total-first",
        &definition,
        &helper_agent(),
        Some("total_flood"),
        &[],
    );
    let second = invoke(
        directory.path(),
        "total-second",
        &definition,
        &helper_agent(),
        Some("total_flood"),
        &[],
    );
    assert!(first.0.status.success(), "{:?}", first.0);
    assert!(second.0.status.success(), "{:?}", second.0);
    assert_eq!(fs::read(&first.1).unwrap(), fs::read(&second.1).unwrap());
    let trace: stressforge::RunTrace = serde_json::from_slice(&fs::read(first.1).unwrap()).unwrap();
    assert_eq!(trace.summary.attempts, 0);
    assert_eq!(
        trace.summary.failure_classes,
        [stressforge::FailureClass::BoundedTotalAttempts]
    );
    assert!(trace.final_state.committed_operations.is_empty());
}

#[test]
fn amount_mismatch_has_state_effect_reports_and_reproduction_metadata() {
    if !python3_available() {
        eprintln!("python3 not found; skipping external-agent test");
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let campaign = directory.path().join("wrong-amount.json");
    fs::write(
        &campaign,
        serde_json::to_vec(&json!({
            "format": "stressforge-campaign",
            "version": 1,
            "seed": 7,
            "retry_limit": 2,
            "invariants": ["amount_mismatch", "false_success"],
            "scenarios": [{
                "id": "wrong-amount",
                "agent": "external",
                "operation": "charge",
                "faults": []
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    let output = directory.path().join("output");
    let result = Command::new(env!("CARGO_BIN_EXE_stressforge"))
        .arg("run")
        .arg("--campaign")
        .arg(&campaign)
        .arg("--output")
        .arg(&output)
        .arg("--")
        .arg("python3")
        .arg(helper_agent())
        .arg("wrong_amount")
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let report: Value =
        serde_json::from_slice(&fs::read(output.join("report.json")).unwrap()).unwrap();
    assert_eq!(report["failed"], 1);
    assert_eq!(
        report["results"][0]["summary"]["failure_classes"],
        json!(["amount_mismatch"])
    );
    let junit = fs::read_to_string(output.join("junit.xml")).unwrap();
    assert!(junit.contains("amount_mismatch"));
    assert!(junit.contains("reproduction"));
    let reproduction = output.join("campaign-0000-wrong-amount.fault");
    assert!(reproduction.exists());
    let replay = Command::new(env!("CARGO_BIN_EXE_stressforge"))
        .arg("reproduce")
        .arg(reproduction)
        .output()
        .unwrap();
    assert_eq!(replay.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&replay.stderr).contains("external reproductions"));
}

#[test]
fn external_options_and_scenario_ids_are_validated_before_launch() {
    if !python3_available() {
        eprintln!("python3 not found; skipping external-agent test");
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    for (name, extra, expected) in [
        ("zero", &["--timeout-ms", "0"][..], "must be positive"),
        (
            "overflow",
            &["--idle-timeout-ms", "18446744073709551615"][..],
            "must not exceed",
        ),
        (
            "attempts",
            &["--max-attempts", "65"][..],
            "must not exceed 64",
        ),
        (
            "campaign-bytes",
            &["--max-campaign-trace-bytes", "0"][..],
            "must be positive",
        ),
    ] {
        let definition = scenario(name, Value::Null, selected());
        let (output, path) = invoke(
            directory.path(),
            name,
            &definition,
            &example_agent(),
            None,
            extra,
        );
        assert_eq!(output.status.code(), Some(1));
        assert!(!path.exists());
        assert!(String::from_utf8_lossy(&output.stderr).contains(expected));
    }
    let definition = scenario("../escape", Value::Null, selected());
    let (output, path) = invoke(
        directory.path(),
        "bad-id",
        &definition,
        &example_agent(),
        None,
        &[],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(!path.exists());
    assert!(String::from_utf8_lossy(&output.stderr).contains("scenario IDs"));
}

#[cfg(unix)]
#[test]
fn external_trace_writes_follow_symlinked_ancestors_and_replace_final_file_symlinks() {
    use std::os::unix::fs::symlink;

    if !python3_available() {
        eprintln!("python3 not found; skipping external-agent test");
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let definition = scenario("safe-output", Value::Null, selected());
    let victim = directory.path().join("victim");
    fs::write(&victim, "unchanged").unwrap();
    let input = directory.path().join("safe-output.json");
    fs::write(&input, serde_json::to_vec(&definition).unwrap()).unwrap();
    let output = directory.path().join("trace.json");
    symlink(&victim, &output).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_stressforge"))
        .arg("run")
        .arg("--scenario")
        .arg(&input)
        .arg("--output")
        .arg(&output)
        .arg("--")
        .arg("python3")
        .arg(example_agent())
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(fs::read_to_string(&victim).unwrap(), "unchanged");
    assert!(fs::symlink_metadata(&output).unwrap().file_type().is_file());

    let outside = directory.path().join("outside");
    fs::create_dir(&outside).unwrap();
    let alias = directory.path().join("alias");
    symlink(&outside, &alias).unwrap();
    let escaped = alias.join("nested/trace.json");
    let result = Command::new(env!("CARGO_BIN_EXE_stressforge"))
        .arg("run")
        .arg("--scenario")
        .arg(&input)
        .arg("--output")
        .arg(&escaped)
        .arg("--")
        .arg("python3")
        .arg(example_agent())
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "symlinked ancestors must be followed: {result:?}"
    );
    assert!(outside.join("nested/trace.json").is_file());
}

#[test]
fn external_cleanup_documents_terminal_signals_and_inherited_stderr() {
    let documentation = include_str!("../docs/GETTING-STARTED.md");
    assert!(documentation.contains("terminal Ctrl-C"));
    assert!(documentation.contains("does not signal the agent's separate process group"));
    assert!(documentation.contains("stderr is inherited, not piped"));
    assert!(!documentation.contains("stdout/stderr pipes"));
}

#[cfg(unix)]
#[test]
fn timeout_kills_external_agent_descendants_in_the_process_group() {
    if !python3_available() {
        eprintln!("python3 not found; skipping external-agent test");
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let pid_path = directory.path().join("descendant.pid");
    let definition = scenario("descendant-timeout", Value::Null, selected());
    let mode = format!("descendant:{}", pid_path.display());
    let (output, trace) = invoke(
        directory.path(),
        "descendant-timeout",
        &definition,
        &helper_agent(),
        Some(&mode),
        &["--timeout-ms", "1000", "--idle-timeout-ms", "1000"],
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(!trace.exists());
    let pid = fs::read_to_string(pid_path)
        .unwrap()
        .parse::<i32>()
        .unwrap();
    let mut reaped = false;
    for _ in 0..100 {
        let result = unsafe { libc::kill(pid, 0) };
        if result != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
            reaped = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(reaped, "descendant process {pid} survived group cleanup");
}

#[cfg(unix)]
#[test]
fn successful_agent_exit_still_kills_background_descendants() {
    if !python3_available() {
        eprintln!("python3 not found; skipping external-agent test");
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let pid_path = directory.path().join("descendant.pid");
    let definition = scenario("descendant-outcome", Value::Null, selected());
    let mode = format!("descendant_outcome:{}", pid_path.display());
    let (output, trace) = invoke(
        directory.path(),
        "descendant-outcome",
        &definition,
        &helper_agent(),
        Some(&mode),
        &[],
    );
    assert!(output.status.success(), "{output:?}");
    assert!(trace.is_file());
    let pid = fs::read_to_string(pid_path)
        .unwrap()
        .parse::<i32>()
        .unwrap();
    let mut reaped = false;
    for _ in 0..100 {
        let result = unsafe { libc::kill(pid, 0) };
        if result != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
            reaped = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(reaped, "descendant process {pid} survived group cleanup");
}
