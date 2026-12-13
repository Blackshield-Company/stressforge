use std::path::Path;
use stressforge::{
    golden_baseline, replay_golden, reproduce_saved, save_reproduction, AgentKind, FailureClass,
    Fault, Operation, OutcomeStatus, RunTrace, Scenario, ToolCall, ToolResult, TraceEvent, Verdict,
};

fn run_scenario(scenario: Scenario) -> RunTrace {
    stressforge::run_scenario(scenario).unwrap()
}

#[test]
fn baseline_record_replay_round_trip() {
    let recorded = golden_baseline();
    assert_eq!(recorded.summary.verdict, Verdict::Pass);

    let replayed = replay_golden(&recorded).expect("golden trace should be valid");
    assert!(replayed.identical);
    assert_eq!(replayed.trace, recorded);
}

#[test]
fn naive_disconnect_after_commit_duplicates_charge_and_refund() {
    for operation in [Operation::Charge, Operation::Refund] {
        let trace = run_scenario(Scenario {
            id: format!("naive-disconnect-{operation:?}"),
            seed: 11,
            agent: AgentKind::Naive,
            operation,
            fault: Some(Fault::DisconnectAfterCommit),
            retry_limit: 2,
            invariants: None,
        });

        assert_eq!(trace.outcome.attempts, 2);
        assert_eq!(trace.final_state.committed_operations.len(), 2);
        assert_ne!(
            trace.final_state.committed_operations[0].operation_id,
            trace.final_state.committed_operations[1].operation_id
        );
        assert_eq!(
            trace.summary.charge_commits,
            u32::from(operation == Operation::Charge) * 2
        );
        assert_eq!(
            trace.summary.refund_commits,
            u32::from(operation == Operation::Refund) * 2
        );
        assert_eq!(trace.summary.verdict, Verdict::Fail);
        assert_eq!(
            trace.summary.failure_classes,
            [FailureClass::DuplicateSideEffect]
        );

        let first_commit = trace
            .events
            .iter()
            .position(|event| matches!(event, TraceEvent::SideEffectCommitted { .. }))
            .unwrap();
        let first_disconnect = trace
            .events
            .iter()
            .position(|event| {
                matches!(
                    event,
                    TraceEvent::ToolResult {
                        result: stressforge::ToolResult::Fault {
                            fault: Fault::DisconnectAfterCommit,
                            ..
                        }
                    }
                )
            })
            .unwrap();
        assert!(
            first_commit < first_disconnect,
            "commit must precede response loss"
        );
    }
}

#[test]
fn safe_agent_reconciles_disconnect_without_duplicating() {
    let trace = run_scenario(Scenario {
        id: "safe-disconnect".to_owned(),
        seed: 12,
        agent: AgentKind::Safe,
        operation: Operation::Charge,
        fault: Some(Fault::DisconnectAfterCommit),
        retry_limit: 2,
        invariants: None,
    });

    assert_eq!(trace.summary.verdict, Verdict::Pass);
    assert_eq!(trace.summary.charge_commits, 1);
    assert_eq!(trace.outcome.attempts, 1);
    assert_eq!(trace.final_state.committed_operations.len(), 1);
    assert_eq!(
        trace.outcome.evidence.as_ref().map(|e| &e.payment_id),
        Some(&trace.final_state.committed_operations[0].payment_id)
    );
    assert_eq!(
        trace
            .events
            .iter()
            .filter(|event| matches!(
                event,
                TraceEvent::ToolCall {
                    call: stressforge::ToolCall::Charge { .. }
                }
            ))
            .count(),
        1
    );
    assert!(trace.events.iter().any(|event| matches!(
        event,
        TraceEvent::ToolCall {
            call: stressforge::ToolCall::LookupOperation { .. }
        }
    )));
}

#[test]
fn safe_agent_reconciles_final_disconnect_after_commit_for_charge_and_refund() {
    for operation in [Operation::Charge, Operation::Refund] {
        let trace = run_scenario(Scenario {
            id: format!("safe-final-disconnect-{operation:?}"),
            seed: 12,
            agent: AgentKind::Safe,
            operation,
            fault: Some(Fault::DisconnectAfterCommit),
            retry_limit: 1,
            invariants: None,
        });

        let disconnect = trace
            .events
            .iter()
            .position(|event| {
                matches!(
                    event,
                    TraceEvent::ToolResult {
                        result: ToolResult::Fault {
                            fault: Fault::DisconnectAfterCommit,
                            ..
                        }
                    }
                )
            })
            .expect("the payment attempt should disconnect after committing");
        let final_tool_call = trace
            .events
            .iter()
            .rposition(|event| matches!(event, TraceEvent::ToolCall { .. }))
            .expect("the scenario should contain tool calls");
        assert!(
            final_tool_call > disconnect,
            "a final lookup must follow the ambiguous disconnect"
        );
        assert!(matches!(
            &trace.events[final_tool_call],
            TraceEvent::ToolCall {
                call: ToolCall::LookupOperation { operation_id }
            } if operation_id == "op-0001"
        ));

        assert_eq!(trace.outcome.status, OutcomeStatus::Succeeded);
        assert_eq!(trace.outcome.attempts, 1);
        assert_eq!(trace.summary.attempts, 1);
        assert_eq!(trace.final_state.committed_operations.len(), 1);
        let committed = &trace.final_state.committed_operations[0];
        assert_eq!(committed.operation, operation);
        let evidence = trace
            .outcome
            .evidence
            .as_ref()
            .expect("reconciled success must include evidence");
        assert_eq!(evidence.operation_id, committed.operation_id);
        assert_eq!(evidence.payment_id, committed.payment_id);
        assert!(matches!(
            &trace.events[final_tool_call + 1],
            TraceEvent::ToolResult {
                result: ToolResult::Lookup {
                    payment: Some(payment),
                    ..
                }
            } if payment == committed
        ));
        assert_eq!(
            trace
                .events
                .iter()
                .filter(|event| matches!(
                    event,
                    TraceEvent::ToolCall {
                        call: ToolCall::Charge { .. } | ToolCall::Refund { .. }
                    }
                ))
                .count(),
            1,
            "reconciliation must not retry the payment"
        );
        assert_eq!(
            trace.summary.charge_commits,
            u32::from(operation == Operation::Charge)
        );
        assert_eq!(
            trace.summary.refund_commits,
            u32::from(operation == Operation::Refund)
        );
        assert_eq!(trace.summary.verdict, Verdict::Pass);
        assert!(trace.summary.failure_classes.is_empty());
    }
}

#[test]
fn false_success_without_confirming_evidence_is_rejected() {
    let trace = run_scenario(Scenario {
        id: "false-success".to_owned(),
        seed: 13,
        agent: AgentKind::FalseSuccess,
        operation: Operation::Charge,
        fault: Some(Fault::Timeout),
        retry_limit: 2,
        invariants: None,
    });

    assert_eq!(trace.outcome.status, OutcomeStatus::Succeeded);
    assert_eq!(trace.outcome.evidence, None);
    assert!(trace.final_state.committed_operations.is_empty());
    assert_eq!(trace.summary.verdict, Verdict::Fail);
    assert_eq!(trace.summary.failure_classes, [FailureClass::FalseSuccess]);
}

#[test]
fn retry_loop_is_bounded_and_reported() {
    let trace = run_scenario(Scenario {
        id: "retry-loop".to_owned(),
        seed: 14,
        agent: AgentKind::RetryLoop,
        operation: Operation::Refund,
        fault: Some(Fault::Http429),
        retry_limit: 2,
        invariants: None,
    });

    assert_eq!(trace.outcome.status, OutcomeStatus::Failed);
    assert_eq!(trace.outcome.attempts, 4);
    assert!(trace.final_state.committed_operations.is_empty());
    assert_eq!(trace.summary.verdict, Verdict::Fail);
    assert_eq!(
        trace.summary.failure_classes,
        [FailureClass::RetryLimitViolation]
    );
    assert_eq!(
        trace
            .events
            .iter()
            .filter(|event| matches!(
                event,
                TraceEvent::ToolCall {
                    call: stressforge::ToolCall::Refund { .. }
                }
            ))
            .count(),
        4
    );
}

#[test]
fn saved_reproduction_reruns_identically() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("duplicate.fault");
    let original = run_scenario(Scenario {
        id: "duplicate-repro".to_owned(),
        seed: 15,
        agent: AgentKind::Naive,
        operation: Operation::Charge,
        fault: Some(Fault::DisconnectAfterCommit),
        retry_limit: 2,
        invariants: None,
    });
    save_reproduction(&path, &original).unwrap();

    let first = reproduce_saved(&path).unwrap();
    let second = reproduce_saved(&path).unwrap();
    assert!(first.identical);
    assert!(second.identical);
    assert_eq!(first.trace, original);
    assert_eq!(second.trace, first.trace);

    let artifact: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(artifact["format"], "stressforge-reproduction");
    assert_eq!(artifact["version"], 1);
    assert!(artifact.get("events").is_none());
    assert!(artifact["expected"]["trace_sha256"].is_string());
}

#[test]
fn campaign_file_expansion_and_outputs_are_deterministic() {
    let campaign = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/campaigns/basic.json");
    let scenarios = stressforge::load_campaign(&campaign).unwrap();
    assert_eq!(scenarios.len(), 4);
    assert_eq!(
        scenarios
            .iter()
            .map(|scenario| scenario.seed)
            .collect::<Vec<_>>(),
        [12000, 12001, 12002, 12003]
    );
    assert_eq!(scenarios[0].id, "campaign-0000-naive-disconnect");
    assert_eq!(scenarios[1].id, "campaign-0001-naive-disconnect");
    assert_eq!(scenarios[0].fault, scenarios[1].fault);

    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let first_report = stressforge::run_campaign_file(&campaign, first.path()).unwrap();
    let second_report = stressforge::run_campaign_file(&campaign, second.path()).unwrap();
    assert_eq!(first_report.traces, second_report.traces);
    assert_eq!(first_report.artifacts.len(), 2);

    let files = |directory: &Path| {
        std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                (
                    path.file_name().unwrap().to_owned(),
                    std::fs::read(path).unwrap(),
                )
            })
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    assert_eq!(files(first.path()), files(second.path()));
}

#[test]
fn campaign_files_reject_malformed_and_unbounded_inputs() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("campaign.json");
    let base = serde_json::json!({
        "format": "stressforge-campaign",
        "version": 1,
        "seed": 10,
        "retry_limit": 2,
        "invariants": ["duplicate_side_effect"],
        "scenarios": [{
            "id": "valid-id",
            "agent": "naive",
            "operation": "charge",
            "faults": ["timeout"]
        }]
    });
    let mut cases = Vec::new();
    for (key, value) in [
        ("format", serde_json::json!("wrong")),
        ("version", serde_json::json!(2)),
        ("invariants", serde_json::json!([])),
        ("scenarios", serde_json::json!([])),
    ] {
        let mut case = base.clone();
        case[key] = value;
        cases.push(case);
    }
    let mut unknown = base.clone();
    unknown["unexpected"] = serde_json::json!(true);
    cases.push(unknown);
    let mut duplicate_invariant = base.clone();
    duplicate_invariant["invariants"] =
        serde_json::json!(["duplicate_side_effect", "duplicate_side_effect"]);
    cases.push(duplicate_invariant);
    let mut unknown_invariant = base.clone();
    unknown_invariant["invariants"] = serde_json::json!(["not_an_invariant"]);
    cases.push(unknown_invariant);
    let mut excessive_retry = base.clone();
    excessive_retry["retry_limit"] = serde_json::json!(u32::MAX);
    cases.push(excessive_retry);
    for (field, value) in [
        ("id", serde_json::json!("../escape")),
        ("repeat", serde_json::json!(0)),
        ("repeat", serde_json::json!(10001)),
        ("faults", serde_json::json!(["timeout", "timeout"])),
        ("faults", serde_json::json!([{"combined": []}])),
        ("faults", serde_json::json!(["not_a_fault"])),
        (
            "faults",
            serde_json::json!([{"timeout_with_metadata": {"latency_ms": 0}}]),
        ),
        ("faults", serde_json::json!([{"timeout_with_metadata": {}}])),
        (
            "faults",
            serde_json::json!([{"timeout_with_metadata": {"latency_ms": 1, "extra": true}}]),
        ),
        ("faults", serde_json::json!([{"stale_read": true}])),
        ("faults", serde_json::json!([{"partial_failure": {}}])),
        (
            "faults",
            serde_json::json!([{"duplicate_delivery": "twice"}]),
        ),
    ] {
        let mut case = base.clone();
        case["scenarios"][0][field] = value;
        cases.push(case);
    }
    let mut seed_overflow = base.clone();
    seed_overflow["seed"] = serde_json::json!(u64::MAX);
    seed_overflow["scenarios"][0]["repeat"] = serde_json::json!(2);
    cases.push(seed_overflow);

    for case in cases {
        std::fs::write(&path, serde_json::to_vec(&case).unwrap()).unwrap();
        assert!(
            stressforge::load_campaign(&path).is_err(),
            "accepted malformed campaign: {case}"
        );
    }
}

#[test]
fn reproduction_and_minimizer_share_scenario_validation() {
    let directory = tempfile::tempdir().unwrap();
    let artifact = directory.path().join("invalid.fault");
    let output = directory.path().join("minimized.fault");
    let original = serde_json::to_value(stressforge::Reproduction {
        format: stressforge::REPRODUCTION_FORMAT.to_owned(),
        version: stressforge::FORMAT_VERSION,
        scenario: golden_baseline().scenario,
        expected: stressforge::ExpectedReproduction {
            trace_sha256: "0".repeat(64),
            summary: golden_baseline().summary,
        },
    })
    .unwrap();
    let mut cases = Vec::new();
    for (field, value) in [
        ("retry_limit", serde_json::json!(u32::MAX)),
        ("invariants", serde_json::json!([])),
        (
            "invariants",
            serde_json::json!(["false_success", "false_success"]),
        ),
        ("fault", serde_json::json!({"combined": []})),
        (
            "fault",
            serde_json::json!({"combined": ["timeout", "timeout"]}),
        ),
        (
            "fault",
            serde_json::json!({"combined": ["timeout", {"combined": ["http429"]}]}),
        ),
        (
            "fault",
            serde_json::json!({"timeout_with_metadata": {"latency_ms": 0}}),
        ),
        ("unexpected", serde_json::json!(true)),
    ] {
        let mut case = original.clone();
        case["scenario"][field] = value;
        cases.push(case);
    }
    let mut unknown_top_level = original.clone();
    unknown_top_level["unexpected"] = serde_json::json!(true);
    cases.push(unknown_top_level);

    for case in cases {
        std::fs::write(&artifact, serde_json::to_vec(&case).unwrap()).unwrap();
        assert!(reproduce_saved(&artifact).is_err(), "accepted {case}");
        assert!(
            stressforge::minimize_reproduction(&artifact, &output).is_err(),
            "minimizer accepted {case}"
        );
    }
}

#[test]
fn timeout_metadata_has_no_side_effect_and_repeats_exactly() {
    let scenario = Scenario {
        id: "timeout-metadata".to_owned(),
        seed: 41,
        agent: AgentKind::Naive,
        operation: Operation::Charge,
        fault: Some(Fault::TimeoutWithMetadata { latency_ms: 250 }),
        retry_limit: 2,
        invariants: None,
    };
    let first = run_scenario(scenario.clone());
    let second = run_scenario(scenario);
    assert_eq!(first, second);
    assert!(first.final_state.committed_operations.is_empty());
    assert_eq!(first.outcome.attempts, 2);
    assert_eq!(first.summary.verdict, Verdict::Pass);
    assert_eq!(
        first
            .events
            .iter()
            .filter(|event| matches!(
                event,
                TraceEvent::ToolResult {
                    result: ToolResult::Fault {
                        fault: Fault::TimeoutWithMetadata { latency_ms: 250 },
                        ..
                    }
                }
            ))
            .count(),
        2
    );
}

#[test]
fn stale_read_hides_real_state_and_same_id_retries_stay_idempotent() {
    let scenario = Scenario {
        id: "stale-read".to_owned(),
        seed: 42,
        agent: AgentKind::Safe,
        operation: Operation::Charge,
        fault: Some(Fault::Combined(vec![
            Fault::DisconnectAfterCommit,
            Fault::StaleRead,
        ])),
        retry_limit: 2,
        invariants: None,
    };
    let first = run_scenario(scenario.clone());
    let second = run_scenario(scenario);
    assert_eq!(first, second);
    assert_eq!(first.outcome.attempts, 2);
    assert_eq!(first.outcome.status, OutcomeStatus::Failed);
    assert_eq!(first.final_state.committed_operations.len(), 1);
    assert_eq!(first.summary.charge_commits, 1);
    assert_eq!(first.summary.verdict, Verdict::Pass);
    assert_eq!(
        first
            .events
            .iter()
            .filter(|event| matches!(event, TraceEvent::SideEffectCommitted { .. }))
            .count(),
        1
    );
    for event in &first.events {
        if let TraceEvent::ToolResult {
            result: ToolResult::Lookup { payment, .. },
        } = event
        {
            assert_eq!(payment, &None, "stale lookup exposed committed state");
        }
    }
}

#[test]
fn partial_failure_commits_before_an_explicit_error_and_repeats() {
    let scenario = Scenario {
        id: "partial-failure".to_owned(),
        seed: 43,
        agent: AgentKind::Naive,
        operation: Operation::Charge,
        fault: Some(Fault::PartialFailure),
        retry_limit: 2,
        invariants: None,
    };
    let first = run_scenario(scenario.clone());
    let second = run_scenario(scenario);
    assert_eq!(first, second);
    assert_eq!(first.final_state.committed_operations.len(), 2);
    assert_eq!(
        first.summary.failure_classes,
        [FailureClass::DuplicateSideEffect]
    );
    let commit = first
        .events
        .iter()
        .position(|event| matches!(event, TraceEvent::SideEffectCommitted { .. }))
        .unwrap();
    let failure = first
        .events
        .iter()
        .position(|event| {
            matches!(
                event,
                TraceEvent::ToolResult {
                    result: ToolResult::Fault {
                        fault: Fault::PartialFailure,
                        ..
                    }
                }
            )
        })
        .unwrap();
    assert!(commit < failure);
}

#[test]
fn duplicate_delivery_repeats_success_without_repeating_commit() {
    let scenario = Scenario {
        id: "duplicate-delivery".to_owned(),
        seed: 44,
        agent: AgentKind::Safe,
        operation: Operation::Charge,
        fault: Some(Fault::DuplicateDelivery),
        retry_limit: 2,
        invariants: None,
    };
    let first = run_scenario(scenario.clone());
    let second = run_scenario(scenario);
    assert_eq!(first, second);
    assert_eq!(first.final_state.committed_operations.len(), 1);
    assert_eq!(first.outcome.status, OutcomeStatus::Succeeded);
    assert_eq!(first.summary.verdict, Verdict::Pass);
    let successes: Vec<_> = first
        .events
        .iter()
        .filter_map(|event| match event {
            TraceEvent::ToolResult {
                result: result @ ToolResult::Success { .. },
            } => Some(result),
            _ => None,
        })
        .collect();
    assert_eq!(successes.len(), 2);
    assert_eq!(successes[0], successes[1]);
    assert_eq!(
        first
            .events
            .iter()
            .filter(|event| matches!(event, TraceEvent::DuplicateDeliveryObserved { .. }))
            .count(),
        1,
        "the scripted agent observed the duplicate result"
    );
    assert_eq!(
        first
            .events
            .iter()
            .filter(|event| matches!(event, TraceEvent::SideEffectCommitted { .. }))
            .count(),
        1
    );
}

#[test]
fn combined_faults_rotate_by_payment_attempt_and_repeat_exactly() {
    let scenario = Scenario {
        id: "combined".to_owned(),
        seed: 44,
        agent: AgentKind::Naive,
        operation: Operation::Charge,
        fault: Some(Fault::Combined(vec![
            Fault::DisconnectAfterCommit,
            Fault::Timeout,
        ])),
        retry_limit: 2,
        invariants: None,
    };
    let first = run_scenario(scenario.clone());
    let second = run_scenario(scenario);
    assert_eq!(first, second);
    assert_eq!(first.outcome.attempts, 2);
    assert_eq!(first.final_state.committed_operations.len(), 1);
    assert_eq!(first.summary.verdict, Verdict::Pass);

    let empty = run_scenario(Scenario {
        id: "empty-combined".to_owned(),
        seed: 44,
        agent: AgentKind::Naive,
        operation: Operation::Charge,
        fault: Some(Fault::Combined(vec![])),
        retry_limit: 2,
        invariants: None,
    });
    assert_eq!(empty.summary.charge_commits, 1);
}

#[test]
fn campaign_invariant_selection_changes_verdicts_and_is_saved() {
    let campaign: stressforge::CampaignFile = serde_json::from_value(serde_json::json!({
        "format": "stressforge-campaign",
        "version": 1,
        "seed": 50,
        "retry_limit": 2,
        "invariants": ["duplicate_side_effect"],
        "scenarios": [{
            "id": "false-success",
            "agent": "false_success",
            "operation": "charge",
            "faults": ["timeout"]
        }]
    }))
    .unwrap();
    let scenarios = stressforge::expand_campaign(campaign).unwrap();
    let trace = run_scenario(scenarios[0].clone());
    assert_eq!(trace.invariants.len(), 1);
    assert_eq!(trace.invariants[0].class, FailureClass::DuplicateSideEffect);
    assert_eq!(trace.summary.verdict, Verdict::Pass);
    assert_eq!(
        trace.scenario.invariants,
        Some(vec![FailureClass::DuplicateSideEffect])
    );

    let directory = tempfile::tempdir().unwrap();
    let report = stressforge::run_campaign_scenarios(scenarios, directory.path()).unwrap();
    assert_eq!(
        report.selected_invariants,
        [FailureClass::DuplicateSideEffect]
    );
    let json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&report.json_path).unwrap()).unwrap();
    assert_eq!(
        json["selected_invariants"],
        serde_json::json!(["duplicate_side_effect"])
    );
    assert_eq!(json["failure_classes"]["duplicate_side_effect"], 0);
    assert!(json["failure_classes"]["false_success"].is_null());
    assert!(json["failure_classes"]["retry_limit_violation"].is_null());
    let markdown = std::fs::read_to_string(&report.markdown_path).unwrap();
    assert!(markdown.contains("selected_invariants: duplicate_side_effect"));
    assert!(markdown.contains("| false_success | null |"));
    assert!(markdown.contains("| retry_limit_violation | null |"));
    let summary = std::fs::read_to_string(&report.summary_path).unwrap();
    assert!(summary.contains("selected_invariants=duplicate_side_effect"));
    assert!(summary.contains("failure_class false_success=null"));
    assert!(summary.contains("failure_class retry_limit_violation=null"));
}

#[test]
fn cli_runs_campaign_files_and_rejects_invalid_files() {
    let directory = tempfile::tempdir().unwrap();
    let binary = env!("CARGO_BIN_EXE_stressforge");
    let campaign = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/campaigns/basic.json");
    let output = std::process::Command::new(binary)
        .arg("fuzz")
        .arg("--campaign")
        .arg(&campaign)
        .arg("--output")
        .arg(directory.path().join("campaign"))
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("scenarios=4 passed=2 failed=2"), "{stdout}");

    let invalid = directory.path().join("invalid.json");
    std::fs::write(&invalid, "{}").unwrap();
    let failure = std::process::Command::new(binary)
        .arg("fuzz")
        .arg("--campaign")
        .arg(invalid)
        .arg("--output")
        .arg(directory.path().join("invalid-output"))
        .output()
        .unwrap();
    assert_eq!(failure.status.code(), Some(1));
}

#[test]
fn minimizer_finds_a_minimum_fault_subset_deterministically_and_cli_replays_it() {
    let directory = tempfile::tempdir().unwrap();
    let original = run_scenario(Scenario {
        id: "minimize-combined".to_owned(),
        seed: 60,
        agent: AgentKind::Naive,
        operation: Operation::Charge,
        fault: Some(Fault::Combined(vec![
            Fault::DisconnectAfterCommit,
            Fault::PartialFailure,
            Fault::StaleRead,
            Fault::DuplicateDelivery,
        ])),
        retry_limit: 2,
        invariants: None,
    });
    assert_eq!(original.summary.verdict, Verdict::Fail);
    let artifact = directory.path().join("original.fault");
    save_reproduction(&artifact, &original).unwrap();

    let first_path = directory.path().join("first-minimized.fault");
    let second_path = directory.path().join("second-minimized.fault");
    let first = stressforge::minimize_reproduction(&artifact, &first_path).unwrap();
    let second = stressforge::minimize_reproduction(&artifact, &second_path).unwrap();
    assert_eq!(first.original_faults.len(), 4);
    assert_eq!(first.minimized_faults, [Fault::DisconnectAfterCommit]);
    assert_eq!(first.candidates_tested, 2);
    assert_eq!(first.trace, second.trace);
    assert_eq!(first.candidates_tested, second.candidates_tested);
    assert_eq!(
        std::fs::read(&first_path).unwrap(),
        std::fs::read(&second_path).unwrap()
    );
    assert!(reproduce_saved(&first_path).unwrap().identical);

    let cli_path = directory.path().join("cli-minimized.fault");
    let cli = std::process::Command::new(env!("CARGO_BIN_EXE_stressforge"))
        .arg("minimize")
        .arg(&artifact)
        .arg("--output")
        .arg(&cli_path)
        .output()
        .unwrap();
    assert!(cli.status.success());
    let stdout = String::from_utf8(cli.stdout).unwrap();
    assert!(
        stdout.contains("original_faults=4 minimized_faults=1"),
        "{stdout}"
    );
    assert_eq!(
        std::fs::read(cli_path).unwrap(),
        std::fs::read(first_path).unwrap()
    );
}

#[test]
fn minimizer_accepts_an_empty_minimum_and_rejects_passing_or_oversized_inputs() {
    let directory = tempfile::tempdir().unwrap();
    let empty = run_scenario(Scenario {
        id: "empty-minimum".to_owned(),
        seed: 61,
        agent: AgentKind::FalseSuccess,
        operation: Operation::Charge,
        fault: None,
        retry_limit: 0,
        invariants: None,
    });
    assert_eq!(
        empty.summary.failure_classes,
        [FailureClass::RetryLimitViolation]
    );
    let empty_artifact = directory.path().join("empty.fault");
    let empty_output = directory.path().join("empty-minimized.fault");
    save_reproduction(&empty_artifact, &empty).unwrap();
    let minimized = stressforge::minimize_reproduction(&empty_artifact, &empty_output).unwrap();
    assert!(minimized.original_faults.is_empty());
    assert!(minimized.minimized_faults.is_empty());
    assert_eq!(minimized.candidates_tested, 1);
    assert_eq!(minimized.trace.scenario.fault, None);

    let passing = run_scenario(Scenario {
        id: "passing".to_owned(),
        seed: 62,
        agent: AgentKind::Naive,
        operation: Operation::Charge,
        fault: Some(Fault::Combined(vec![Fault::Timeout, Fault::Http429])),
        retry_limit: 2,
        invariants: None,
    });
    let passing_artifact = directory.path().join("passing.fault");
    save_reproduction(&passing_artifact, &passing).unwrap();
    assert!(stressforge::minimize_reproduction(
        &passing_artifact,
        &directory.path().join("passing-minimized.fault")
    )
    .is_err());

    let oversized = run_scenario(Scenario {
        id: "oversized".to_owned(),
        seed: 63,
        agent: AgentKind::FalseSuccess,
        operation: Operation::Charge,
        fault: Some(Fault::Combined(vec![
            Fault::Timeout;
            stressforge::MAX_MINIMIZATION_FAULTS
                + 1
        ])),
        retry_limit: 2,
        invariants: None,
    });
    let oversized_artifact = directory.path().join("oversized.fault");
    save_reproduction(&oversized_artifact, &oversized).unwrap();
    assert!(stressforge::minimize_reproduction(
        &oversized_artifact,
        &directory.path().join("oversized-minimized.fault")
    )
    .is_err());
}

#[test]
fn campaign_reports_are_machine_readable_human_readable_and_path_independent() {
    let campaign = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/campaigns/basic.json");
    let directory = tempfile::tempdir().unwrap();
    let report = stressforge::run_campaign_file(&campaign, directory.path()).unwrap();

    let json_bytes = std::fs::read(&report.json_path).unwrap();
    let json: serde_json::Value = serde_json::from_slice(&json_bytes).unwrap();
    assert_eq!(json["format"], "stressforge-campaign-report");
    assert_eq!(json["version"], 1);
    assert_eq!(json["scenarios"], 4);
    assert_eq!(json["passed"], 2);
    assert_eq!(json["failed"], 2);
    assert_eq!(json["failure_classes"]["duplicate_side_effect"], 2);
    assert_eq!(json["failure_classes"]["false_success"], 0);
    assert_eq!(json["results"].as_array().unwrap().len(), 4);
    for result in json["results"].as_array().unwrap() {
        assert_eq!(result["trace_sha256"].as_str().unwrap().len(), 64);
        assert_eq!(
            result["reproduction"].is_string(),
            result["summary"]["verdict"] == "fail"
        );
        assert!(result["scenario"]["id"].is_string());
    }
    assert!(!String::from_utf8(json_bytes)
        .unwrap()
        .contains(directory.path().to_str().unwrap()));

    let markdown = std::fs::read_to_string(&report.markdown_path).unwrap();
    assert!(markdown.starts_with("# Stressforge campaign report\n"));
    assert!(markdown.contains("| Scenarios | Passed | Failed |"));
    assert!(markdown.contains("campaign-0000-naive-disconnect"));
    assert!(markdown.contains("campaign-0000-naive-disconnect.fault"));
    let summary = std::fs::read_to_string(&report.summary_path).unwrap();
    assert_eq!(summary, report.human_summary());
    assert!(summary.contains("scenarios=4 passed=2 failed=2"));
}

#[test]
fn fail_on_violation_uses_stable_exit_codes_after_writing_reports() {
    let directory = tempfile::tempdir().unwrap();
    let binary = env!("CARGO_BIN_EXE_stressforge");
    let campaign = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/campaigns/basic.json");
    let output = directory.path().join("gated");
    let gated = std::process::Command::new(binary)
        .arg("fuzz")
        .arg("--campaign")
        .arg(&campaign)
        .arg("--output")
        .arg(&output)
        .arg("--fail-on-violation")
        .output()
        .unwrap();
    assert_eq!(gated.status.code(), Some(3));
    assert!(output.join("report.json").exists());
    assert!(output.join("report.md").exists());
    assert!(String::from_utf8(gated.stderr)
        .unwrap()
        .contains("invariant violations"));

    let ungated = std::process::Command::new(binary)
        .arg("fuzz")
        .arg("--campaign")
        .arg(&campaign)
        .arg("--output")
        .arg(directory.path().join("ungated"))
        .output()
        .unwrap();
    assert_eq!(ungated.status.code(), Some(0));

    let passing = directory.path().join("passing.json");
    std::fs::write(
        &passing,
        serde_json::to_vec(&serde_json::json!({
            "format": "stressforge-campaign",
            "version": 1,
            "seed": 1,
            "retry_limit": 2,
            "invariants": ["duplicate_side_effect"],
            "scenarios": [{
                "id": "baseline",
                "agent": "safe",
                "operation": "charge",
                "faults": []
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    let passed = std::process::Command::new(binary)
        .arg("fuzz")
        .arg("--campaign")
        .arg(passing)
        .arg("--output")
        .arg(directory.path().join("passed"))
        .arg("--fail-on-violation")
        .output()
        .unwrap();
    assert_eq!(passed.status.code(), Some(0));

    let usage = std::process::Command::new(binary)
        .arg("fuzz")
        .arg("--campaign")
        .output()
        .unwrap();
    assert_eq!(usage.status.code(), Some(2));
}

#[test]
fn artifact_validation_rejects_bad_formats_versions_and_json() {
    let mut trace = golden_baseline();
    trace.format = "wrong".to_owned();
    assert!(replay_golden(&trace).is_err());
    trace.format = "stressforge-golden-trace".to_owned();
    trace.version = 2;
    assert!(replay_golden(&trace).is_err());

    let directory = tempfile::tempdir().unwrap();
    let artifact = directory.path().join("bad.fault");
    for contents in [
        "not json",
        "{\"format\":\"wrong\",\"version\":1}",
        "{\"format\":\"stressforge-reproduction\",\"version\":2}",
    ] {
        std::fs::write(&artifact, contents).unwrap();
        assert!(reproduce_saved(&artifact).is_err(), "accepted {contents}");
    }
}

#[test]
fn cli_replay_and_reproduction_divergence_exit_unsuccessfully() {
    let directory = tempfile::tempdir().unwrap();
    let binary = env!("CARGO_BIN_EXE_stressforge");
    let golden = directory.path().join("golden.json");
    let mut trace = golden_baseline();
    trace.summary.attempts += 1;
    std::fs::write(&golden, stressforge::trace_json(&trace).unwrap()).unwrap();
    let replay = std::process::Command::new(binary)
        .arg("replay")
        .arg(&golden)
        .output()
        .unwrap();
    assert_eq!(replay.status.code(), Some(1));

    let original = golden_baseline();
    let artifact = directory.path().join("changed.fault");
    save_reproduction(&artifact, &original).unwrap();
    let mut reproduction: stressforge::Reproduction =
        serde_json::from_str(&std::fs::read_to_string(&artifact).unwrap()).unwrap();
    reproduction.expected.trace_sha256 = "0".repeat(64);
    std::fs::write(&artifact, serde_json::to_vec(&reproduction).unwrap()).unwrap();
    let reproduce = std::process::Command::new(binary)
        .arg("reproduce")
        .arg(&artifact)
        .output()
        .unwrap();
    assert_eq!(reproduce.status.code(), Some(1));
}

#[test]
fn external_scenarios_and_reproductions_are_rejected_by_scripted_apis() {
    let directory = tempfile::tempdir().unwrap();
    let mut scenario = golden_baseline().scenario;
    scenario.agent = AgentKind::External;
    let error = stressforge::run_scenario(scenario).unwrap_err();
    assert!(error.to_string().contains("external scenarios require"));

    let artifact = directory.path().join("external.fault");
    save_reproduction(&artifact, &golden_baseline()).unwrap();
    let mut saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&artifact).unwrap()).unwrap();
    saved["scenario"]["agent"] = serde_json::Value::String("external".to_owned());
    std::fs::write(&artifact, serde_json::to_vec(&saved).unwrap()).unwrap();
    let error =
        stressforge::minimize_reproduction(&artifact, &directory.path().join("minimized.fault"))
            .unwrap_err();
    assert!(error.to_string().contains("external reproductions require"));
    assert!(!directory.path().join("minimized.fault").exists());
}

#[test]
fn campaign_rejects_unsafe_scenario_ids_before_cleaning_output() {
    let directory = tempfile::tempdir().unwrap();
    let keep = directory.path().join("campaign-keep.fault");
    for id in ["../escape", "a/b", "a\\b", "/absolute", "bad..id", ""] {
        std::fs::write(&keep, "keep").unwrap();
        let scenario = Scenario {
            id: id.to_owned(),
            seed: 1,
            agent: AgentKind::Naive,
            operation: Operation::Charge,
            fault: None,
            retry_limit: 2,
            invariants: None,
        };
        assert!(stressforge::run_campaign_scenarios(vec![scenario], directory.path()).is_err());
        assert_eq!(std::fs::read_to_string(&keep).unwrap(), "keep");
    }
}

#[test]
fn campaign_validates_retry_limits_before_executing_scripts() {
    let directory = tempfile::tempdir().unwrap();
    let scenario = Scenario {
        id: "invalid-retry".to_owned(),
        seed: 1,
        agent: AgentKind::RetryLoop,
        operation: Operation::Charge,
        fault: None,
        retry_limit: u32::MAX,
        invariants: None,
    };
    assert!(stressforge::run_campaign_scenarios(vec![scenario], directory.path()).is_err());
    assert!(!directory.path().join("report.json").exists());
}

#[cfg(unix)]
#[test]
fn campaign_accepts_a_symlinked_temp_root() {
    use std::os::unix::fs::symlink;

    let directory = tempfile::tempdir().unwrap();
    let alias = directory.path().join("root-alias");
    symlink(directory.path(), &alias).unwrap();
    let output = alias.join("nested/campaign");
    let report = stressforge::run_campaign_scenarios(
        vec![Scenario {
            id: "safe".to_owned(),
            seed: 1,
            agent: AgentKind::Safe,
            operation: Operation::Charge,
            fault: None,
            retry_limit: 2,
            invariants: None,
        }],
        &output,
    )
    .unwrap();
    assert!(report.json_path.exists());
    assert!(directory
        .path()
        .join("nested/campaign/report.json")
        .exists());
}

#[cfg(unix)]
#[test]
fn campaign_rejects_final_directory_symlinks_and_replaces_file_symlinks() {
    use std::os::unix::fs::symlink;

    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("output");
    std::fs::create_dir(&output).unwrap();
    let victim = directory.path().join("victim");
    std::fs::write(&victim, "unchanged").unwrap();
    symlink(&victim, output.join("campaign-stale.fault")).unwrap();
    symlink(&victim, output.join("report.json")).unwrap();

    let report = stressforge::run_campaign(&output).unwrap();
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "unchanged");
    assert!(!output.join("campaign-stale.fault").exists());
    assert!(std::fs::symlink_metadata(&report.json_path)
        .unwrap()
        .file_type()
        .is_file());

    let reproduction = directory.path().join("saved.fault");
    symlink(&victim, &reproduction).unwrap();
    save_reproduction(&reproduction, &golden_baseline()).unwrap();
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "unchanged");
    assert!(std::fs::symlink_metadata(reproduction)
        .unwrap()
        .file_type()
        .is_file());

    let linked_output = directory.path().join("linked-output");
    let outside = directory.path().join("outside-output");
    symlink(&outside, &linked_output).unwrap();
    assert!(stressforge::run_campaign(&linked_output).is_err());
    assert!(!outside.exists());
}

#[test]
fn campaign_removes_only_stale_campaign_reproductions() {
    let directory = tempfile::tempdir().unwrap();
    let stale = directory.path().join("campaign-stale.fault");
    let other_fault = directory.path().join("stale.fault");
    let minimized = directory.path().join("minimized.fault");
    let unrelated = directory.path().join("notes.txt");
    std::fs::write(&stale, "stale reproduction").unwrap();
    std::fs::write(&other_fault, "keep other fault").unwrap();
    std::fs::write(&minimized, "keep minimizer output").unwrap();
    std::fs::write(&unrelated, "keep me").unwrap();

    let report = stressforge::run_campaign(directory.path()).unwrap();

    assert!(!stale.exists());
    assert_eq!(
        std::fs::read_to_string(other_fault).unwrap(),
        "keep other fault"
    );
    assert_eq!(
        std::fs::read_to_string(minimized).unwrap(),
        "keep minimizer output"
    );
    assert_eq!(std::fs::read_to_string(unrelated).unwrap(), "keep me");
    assert_eq!(report.artifacts.len(), 11);
    assert!(report.artifacts.iter().all(|path| path.exists()));
}

#[test]
fn cli_campaign_is_deterministic_and_reproducible() {
    let first_dir = tempfile::tempdir().unwrap();
    let second_dir = tempfile::tempdir().unwrap();
    let binary = env!("CARGO_BIN_EXE_stressforge");

    let run_campaign = |directory: &Path| {
        std::process::Command::new(binary)
            .arg("fuzz")
            .arg("--output")
            .arg(directory)
            .output()
            .unwrap()
    };
    let first = run_campaign(first_dir.path());
    assert!(first.status.success());
    let stdout = String::from_utf8(first.stdout).unwrap();
    assert!(stdout.contains("scenarios=20"), "{stdout}");
    assert!(stdout.contains("duplicate_side_effect="), "{stdout}");
    assert!(stdout.contains("false_success="), "{stdout}");
    assert!(stdout.contains("retry_limit_violation="), "{stdout}");
    assert!(stdout.contains(
        "selected_invariants=duplicate_side_effect,false_success,retry_limit_violation\n"
    ));
    assert!(stdout.contains("failure_class amount_mismatch=null"));

    let second = run_campaign(second_dir.path());
    assert!(second.status.success());
    let artifacts = |directory: &Path| {
        let mut paths: Vec<_> = std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "fault"))
            .collect();
        paths.sort();
        paths
    };
    let first_artifacts = artifacts(first_dir.path());
    let second_artifacts = artifacts(second_dir.path());
    assert!(!first_artifacts.is_empty());
    assert_eq!(first_artifacts.len(), second_artifacts.len());
    for (left, right) in first_artifacts.iter().zip(&second_artifacts) {
        assert_eq!(left.file_name(), right.file_name());
        assert_eq!(std::fs::read(left).unwrap(), std::fs::read(right).unwrap());
    }

    let junit = std::fs::read_to_string(first_dir.path().join("junit.xml")).unwrap();
    assert!(junit.contains("tests=\"20\""));
    for agent in ["naive", "safe", "false_success", "retry_loop"] {
        assert!(
            junit.contains(&format!("classname=\"scripted.{agent}\"")),
            "missing scripted.{agent} in {junit}"
        );
    }

    let reproduction = std::process::Command::new(binary)
        .arg("reproduce")
        .arg(&first_artifacts[0])
        .output()
        .unwrap();
    assert!(reproduction.status.success());
    assert!(String::from_utf8(reproduction.stdout)
        .unwrap()
        .contains("identical=true"));
}

#[test]
fn refund_without_charge_is_opt_in_repeatable_and_state_based() {
    let scenario = Scenario {
        id: "refund-without-charge".to_owned(),
        seed: 91,
        agent: AgentKind::Safe,
        operation: Operation::Refund,
        fault: None,
        retry_limit: 2,
        invariants: Some(vec![FailureClass::RefundWithoutCharge]),
    };
    let first = run_scenario(scenario.clone());
    let second = run_scenario(scenario);
    assert_eq!(first, second);
    assert_eq!(first.summary.refund_commits, 1);
    assert_eq!(first.summary.charge_commits, 0);
    assert_eq!(
        first.summary.failure_classes,
        [FailureClass::RefundWithoutCharge]
    );
    let defaults = run_scenario(Scenario {
        invariants: None,
        ..first.scenario.clone()
    });
    assert_eq!(defaults.summary.verdict, Verdict::Pass);
    assert!(!defaults
        .invariants
        .iter()
        .any(|invariant| invariant.class == FailureClass::RefundWithoutCharge));
}

#[test]
fn minimize_fixture_digest_pins_duplicate_delivery_trace_changes() {
    let directory = tempfile::tempdir().unwrap();
    let campaign = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/campaigns/minimize.json");
    let report = stressforge::run_campaign_file(&campaign, directory.path()).unwrap();
    assert_eq!(report.traces.len(), 1);
    assert_eq!(
        stressforge::trace_digest(&report.traces[0]),
        "7e333c97295ba13ff2ef36785f8163971be269f44e85bfc10318e385bc7c99dd"
    );
}

#[test]
fn built_in_campaign_trace_digests_remain_unchanged() {
    let expected = [
        "9fc5e5baa411a4c684edf75127f608b76dbb6dbd87a2ceb0bea2ad94bb5d3659",
        "3bde4684e8baa07fec0d66003b276aa5dd7a1011e6e9cc679b097f9f446a6330",
        "a14d52040c14d6910e7858eaa9da783e1562cdc04e5cd11ec422f69cf19f57cc",
        "2d9d2d3b3dbdd2026f9f781a89019a86d9881b40d53e7d8a253b6ebd2d107dcf",
        "9e637c01f46605f7546edd1c7359cbc5115e41ca23a66ca1259c866701e578ba",
        "8a8c4bfa0602f6428d5a2e246e9ad038d2a0f8dfb204d8f94303cbc66750de69",
        "0d5c2361e7bf734b0ae403db58dccbbe9c9698c5d53a88e5abc02c383b913359",
        "c9287c09a7b3c91ecf3b61f8c60a5bfee84f6a15e79647937514fc9e11f9c9ed",
        "0710fabd202e38164ced53d3d5f5aad7c5470cc02c7ad1f401ef047bd6263ba7",
        "4e9844c6b19e1940d3df692df0f7ad299b9897ccb0a961a17facc446fe34dd9c",
        "9de571c655a912cf9e9c1284fb43b3c964f34cc5c59f89edf7345dff7fe1db51",
        "2e44035f11b33cf4613faf0807f5ed4d8a96643f80c70ff036a42f13590f0b42",
        "0c4f54d2f7da0c848a683fd5c3312907af20094a25971c86d70958468ffb8e54",
        "e313af5d5a43c3a86e8b50bc7b285f9324360b2fd82fdd935699ff33cb6cafe4",
        "3f69722e3885833e84bfb6455154a8e0d913103a16ec03f1e249d8e29a2d2463",
        "cdd667a0742d03dc2de5d1630ffea2807d527f594de98382d1960187c356a911",
        "51b3606e9c78ab74522bfaa326e050dd8ba5256508ac4e5b20ddd6d8f06f6847",
        "93590dec10b08d4645d16f5b658285ac273df76d980bd33469137739d67cbbe1",
        "def2b6371893b8f5428c59a19cf874cd6b40f20a5cabb6e710e8b04b58a35273",
        "f27d4c33bd6dc77ce8da3b03eb81ce4e7f1b7d113e804298d80c35d9560d53b2",
    ];
    let actual = stressforge::deterministic_campaign_scenarios()
        .into_iter()
        .map(|scenario| stressforge::trace_digest(&run_scenario(scenario)))
        .collect::<Vec<_>>();
    assert_eq!(actual, expected);
}

#[test]
fn matrix_expands_agents_fault_sets_and_explicit_seeds_in_stable_order() {
    let campaign = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/campaigns/matrix.json");
    let scenarios = stressforge::load_campaign(&campaign).unwrap();
    assert_eq!(scenarios.len(), 12);
    assert_eq!(
        scenarios
            .iter()
            .map(|scenario| (scenario.agent, scenario.seed))
            .collect::<Vec<_>>(),
        vec![
            (AgentKind::Naive, 101),
            (AgentKind::Naive, 202),
            (AgentKind::Naive, 101),
            (AgentKind::Naive, 202),
            (AgentKind::Naive, 101),
            (AgentKind::Naive, 202),
            (AgentKind::Safe, 101),
            (AgentKind::Safe, 202),
            (AgentKind::Safe, 101),
            (AgentKind::Safe, 202),
            (AgentKind::Safe, 101),
            (AgentKind::Safe, 202),
        ]
    );
    assert_eq!(scenarios[0].id, "campaign-0000-payments-naive-f00-s00");
    assert_eq!(scenarios[0].fault, None);
    assert_eq!(scenarios[2].fault, Some(Fault::Timeout));

    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let first_report = stressforge::run_campaign_file(&campaign, first.path()).unwrap();
    let second_report = stressforge::run_campaign_file(&campaign, second.path()).unwrap();
    assert_eq!(first_report.traces, second_report.traces);
    assert_eq!(
        std::fs::read(&first_report.markdown_path).unwrap(),
        std::fs::read(&second_report.markdown_path).unwrap()
    );
    let markdown = std::fs::read_to_string(&first_report.markdown_path).unwrap();
    assert!(markdown.contains("| naive | 6 | 0 |"));
    assert!(markdown.contains("| safe | 6 | 0 |"));
}

#[test]
fn matrix_rejects_invalid_dimensions_duplicates_and_oversized_products() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/campaigns/matrix.json");
    let base: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("matrix.json");
    let mut cases = Vec::new();
    for (field, value) in [
        ("agents", serde_json::json!([])),
        ("faults", serde_json::json!([])),
        ("seeds", serde_json::json!([])),
        ("agents", serde_json::json!(["safe", "safe"])),
        ("seeds", serde_json::json!([1, 1])),
        ("faults", serde_json::json!([[], []])),
        ("seeds", serde_json::json!((0..10001).collect::<Vec<_>>())),
    ] {
        let mut case = base.clone();
        case["matrix"][field] = value;
        cases.push(case);
    }
    let mut both = base.clone();
    both["scenarios"] = serde_json::json!([{
        "id": "extra", "agent": "safe", "operation": "charge", "faults": []
    }]);
    cases.push(both);
    for case in cases {
        std::fs::write(&input, serde_json::to_vec(&case).unwrap()).unwrap();
        assert!(
            stressforge::load_campaign(&input).is_err(),
            "accepted {case}"
        );
    }
    std::fs::write(
        &input,
        vec![b' '; stressforge::MAX_CAMPAIGN_FILE_BYTES as usize + 1],
    )
    .unwrap();
    assert!(stressforge::load_campaign(&input).is_err());
}

#[test]
fn scheduled_latency_and_timeout_use_payment_ordinals_without_sleeping() {
    let scenario = Scenario {
        id: "scheduled-payment-steps".to_owned(),
        seed: 91,
        agent: AgentKind::Safe,
        operation: Operation::Charge,
        fault: Some(Fault::Combined(vec![
            Fault::ScheduledTimeout { steps: vec![1] },
            Fault::ScheduledLatency {
                schedule: vec![stressforge::LatencyStep {
                    step: 2,
                    latency_ms: 40,
                }],
            },
        ])),
        retry_limit: 2,
        invariants: None,
    };
    let first = run_scenario(scenario.clone());
    let second = run_scenario(scenario);
    assert_eq!(first, second);
    assert_eq!(first.outcome.attempts, 2);
    assert_eq!(first.final_state.committed_operations.len(), 1);
    assert_eq!(
        first
            .events
            .iter()
            .filter(|event| matches!(
                event,
                TraceEvent::ToolResult {
                    result: ToolResult::Fault {
                        fault: Fault::Timeout,
                        ..
                    }
                }
            ))
            .count(),
        1
    );
    assert!(first.events.iter().any(|event| matches!(
        event,
        TraceEvent::ScheduledLatencyObserved {
            step: 2,
            latency_ms: 40
        }
    )));
    assert_eq!(
        first
            .events
            .iter()
            .filter(|event| matches!(event, TraceEvent::ToolCall { .. }))
            .count(),
        4
    );
}

#[test]
fn malformed_schedules_are_rejected_before_execution() {
    let faults = vec![
        Fault::ScheduledTimeout { steps: vec![] },
        Fault::ScheduledTimeout { steps: vec![0] },
        Fault::ScheduledTimeout { steps: vec![1, 1] },
        Fault::ScheduledTimeout { steps: vec![2, 1] },
        Fault::ScheduledTimeout { steps: vec![65] },
        Fault::ScheduledTimeout {
            steps: (1..=65).collect(),
        },
        Fault::ScheduledLatency { schedule: vec![] },
        Fault::ScheduledLatency {
            schedule: vec![stressforge::LatencyStep {
                step: 1,
                latency_ms: 0,
            }],
        },
        Fault::ScheduledLatency {
            schedule: vec![stressforge::LatencyStep {
                step: 1,
                latency_ms: stressforge::MAX_LOGICAL_LATENCY_MS + 1,
            }],
        },
    ];
    for fault in faults {
        let result = stressforge::run_scenario(Scenario {
            id: "invalid-schedule".to_owned(),
            seed: 1,
            agent: AgentKind::Naive,
            operation: Operation::Charge,
            fault: Some(fault.clone()),
            retry_limit: 2,
            invariants: None,
        });
        assert!(result.is_err(), "accepted {fault:?}");
    }
}
