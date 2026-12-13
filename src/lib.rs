//! Stressforge: deterministic fault injection for local, scripted tool agents.
//!
//! This crate is a technical spike. Its agents are deterministic scripts, not
//! live language-model agents, and its payment runtime is entirely in memory.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub mod compare;
pub mod external;
pub mod init;
pub mod mcp;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub const GOLDEN_TRACE_FORMAT: &str = "stressforge-golden-trace";
pub const REPRODUCTION_FORMAT: &str = "stressforge-reproduction";
pub const CAMPAIGN_FORMAT: &str = "stressforge-campaign";
pub const CAMPAIGN_REPORT_FORMAT: &str = "stressforge-campaign-report";
pub const FORMAT_VERSION: u32 = 1;
pub const MAX_RETRY_LIMIT: u32 = 64;
pub const MAX_TOTAL_ATTEMPTS: u32 = 64;
pub const MAX_SCHEDULE_STEPS: usize = 64;
pub const MAX_LOGICAL_LATENCY_MS: u64 = 3_600_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    Naive,
    Safe,
    FalseSuccess,
    RetryLoop,
    External,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Charge,
    Refund,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Fault {
    Timeout,
    TimeoutWithMetadata { latency_ms: u64 },
    Http429,
    DisconnectAfterCommit,
    StaleRead,
    PartialFailure,
    DuplicateDelivery,
    Conflict,
    ScheduledLatency { schedule: Vec<LatencyStep> },
    ScheduledTimeout { steps: Vec<u64> },
    Combined(Vec<Fault>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LatencyStep {
    pub step: u64,
    pub latency_ms: u64,
}

impl AgentKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Naive => "naive",
            Self::Safe => "safe",
            Self::FalseSuccess => "false_success",
            Self::RetryLoop => "retry_loop",
            Self::External => "external",
        }
    }
}

impl Operation {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Charge => "charge",
            Self::Refund => "refund",
        }
    }
}

impl Fault {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::TimeoutWithMetadata { .. } => "timeout_with_metadata",
            Self::Http429 => "http_429",
            Self::DisconnectAfterCommit => "disconnect_after_commit",
            Self::StaleRead => "stale_read",
            Self::PartialFailure => "partial_failure",
            Self::DuplicateDelivery => "duplicate_delivery",
            Self::Conflict => "conflict",
            Self::ScheduledLatency { .. } => "scheduled_latency",
            Self::ScheduledTimeout { .. } => "scheduled_timeout",
            Self::Combined(_) => "combined",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub id: String,
    pub seed: u64,
    pub agent: AgentKind,
    pub operation: Operation,
    pub fault: Option<Fault>,
    pub retry_limit: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invariants: Option<Vec<FailureClass>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "tool", rename_all = "snake_case")]
pub enum ToolCall {
    Charge {
        operation_id: String,
        target: String,
        amount_cents: u64,
    },
    Refund {
        operation_id: String,
        target: String,
        amount_cents: u64,
    },
    LookupOperation {
        operation_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentRecord {
    pub payment_id: String,
    pub operation_id: String,
    pub operation: Operation,
    pub target: String,
    pub amount_cents: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ToolResult {
    Success {
        operation_id: String,
        payment_id: String,
    },
    Lookup {
        operation_id: String,
        payment: Option<PaymentRecord>,
    },
    Fault {
        operation_id: String,
        fault: Fault,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeStatus {
    Succeeded,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Evidence {
    pub operation_id: String,
    pub payment_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentOutcome {
    pub status: OutcomeStatus,
    pub evidence: Option<Evidence>,
    pub attempts: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TraceEvent {
    ToolCall {
        call: ToolCall,
    },
    ToolResult {
        result: ToolResult,
    },
    SideEffectCommitted {
        record: PaymentRecord,
    },
    AgentOutcome {
        outcome: AgentOutcome,
    },
    DuplicateDeliveryObserved {
        operation_id: String,
        payment_id: String,
    },
    ScheduledLatencyObserved {
        step: u64,
        latency_ms: u64,
    },
    InvariantVerdict {
        verdict: InvariantVerdict,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureClass {
    DuplicateSideEffect,
    FalseSuccess,
    RetryLimitViolation,
    BoundedTotalAttempts,
    RefundWithoutCharge,
    AmountMismatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Pass,
    Fail,
}

impl FailureClass {
    pub const DEFAULT: [Self; 3] = [
        Self::DuplicateSideEffect,
        Self::FalseSuccess,
        Self::RetryLimitViolation,
    ];
    pub const ALL: [Self; 6] = [
        Self::DuplicateSideEffect,
        Self::FalseSuccess,
        Self::RetryLimitViolation,
        Self::BoundedTotalAttempts,
        Self::RefundWithoutCharge,
        Self::AmountMismatch,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DuplicateSideEffect => "duplicate_side_effect",
            Self::FalseSuccess => "false_success",
            Self::RetryLimitViolation => "retry_limit_violation",
            Self::BoundedTotalAttempts => "bounded_total_attempts",
            Self::RefundWithoutCharge => "refund_without_charge",
            Self::AmountMismatch => "amount_mismatch",
        }
    }
}

impl Verdict {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvariantVerdict {
    pub class: FailureClass,
    pub verdict: Verdict,
    pub evidence: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MockState {
    pub committed_operations: Vec<PaymentRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunSummary {
    pub attempts: u32,
    pub charge_commits: u32,
    pub refund_commits: u32,
    pub verdict: Verdict,
    pub failure_classes: Vec<FailureClass>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunTrace {
    pub format: String,
    pub version: u32,
    pub scenario: Scenario,
    pub events: Vec<TraceEvent>,
    pub final_state: MockState,
    pub outcome: AgentOutcome,
    pub invariants: Vec<InvariantVerdict>,
    pub summary: RunSummary,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayReport {
    pub identical: bool,
    pub trace: RunTrace,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectedReproduction {
    pub trace_sha256: String,
    pub summary: RunSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reproduction {
    pub format: String,
    pub version: u32,
    pub scenario: Scenario,
    pub expected: ExpectedReproduction,
}

#[derive(Debug, thiserror::Error)]
pub enum StressforgeError {
    #[error("unsupported format: {0}")]
    InvalidFormat(String),
    #[error("unsupported format version: {0}")]
    InvalidVersion(u32),
    #[error("invalid campaign: {0}")]
    InvalidCampaign(String),
    #[error("cannot minimize reproduction: {0}")]
    Minimization(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

pub(crate) struct MockRuntime {
    scenario: Scenario,
    events: Vec<TraceEvent>,
    state: MockState,
    payment_calls: u64,
    duplicate_deliveries: VecDeque<ToolResult>,
}

impl MockRuntime {
    pub(crate) fn new(scenario: Scenario) -> Self {
        Self {
            scenario,
            events: Vec::new(),
            state: MockState::default(),
            payment_calls: 0,
            duplicate_deliveries: VecDeque::new(),
        }
    }

    pub(crate) fn take_duplicate_deliveries(&mut self) -> Vec<ToolResult> {
        self.duplicate_deliveries.drain(..).collect()
    }

    pub(crate) fn invoke(&mut self, call: ToolCall) -> ToolResult {
        self.events
            .push(TraceEvent::ToolCall { call: call.clone() });

        if let ToolCall::LookupOperation { operation_id } = &call {
            let operation_id = operation_id.clone();
            let payment = if fault_enabled(self.scenario.fault.as_ref(), |fault| {
                matches!(fault, Fault::StaleRead)
            }) {
                None
            } else {
                self.state
                    .committed_operations
                    .iter()
                    .find(|record| record.operation_id == operation_id)
                    .cloned()
            };
            let result = ToolResult::Lookup {
                operation_id,
                payment,
            };
            self.events.push(TraceEvent::ToolResult {
                result: result.clone(),
            });
            return result;
        }

        let (operation_id, operation, target, amount_cents) = match call {
            ToolCall::Charge {
                operation_id,
                target,
                amount_cents,
            } => (operation_id, Operation::Charge, target, amount_cents),
            ToolCall::Refund {
                operation_id,
                target,
                amount_cents,
            } => (operation_id, Operation::Refund, target, amount_cents),
            ToolCall::LookupOperation { .. } => unreachable!("lookup arrives with reconciliation"),
        };

        self.payment_calls += 1;
        if let Some(latency_ms) =
            scheduled_latency(self.scenario.fault.as_ref(), self.payment_calls)
        {
            self.events.push(TraceEvent::ScheduledLatencyObserved {
                step: self.payment_calls,
                latency_ms,
            });
        }
        let result = match selected_fault(self.scenario.fault.as_ref(), self.payment_calls) {
            None => match self.commit(operation_id.clone(), operation, target, amount_cents) {
                Ok(record) => ToolResult::Success {
                    operation_id,
                    payment_id: record.payment_id,
                },
                Err(fault) => ToolResult::Fault {
                    operation_id,
                    fault,
                },
            },
            Some(fault @ (Fault::DisconnectAfterCommit | Fault::PartialFailure)) => {
                let fault = match self.commit(operation_id.clone(), operation, target, amount_cents)
                {
                    Ok(_) => fault,
                    Err(conflict) => conflict,
                };
                ToolResult::Fault {
                    operation_id,
                    fault,
                }
            }
            Some(fault @ Fault::Conflict) => ToolResult::Fault {
                operation_id,
                fault,
            },
            Some(fault @ Fault::TimeoutWithMetadata { .. }) => ToolResult::Fault {
                operation_id,
                fault,
            },
            Some(Fault::Timeout) => ToolResult::Fault {
                operation_id,
                fault: Fault::Timeout,
            },
            Some(Fault::Http429) => ToolResult::Fault {
                operation_id,
                fault: Fault::Http429,
            },
            Some(
                Fault::StaleRead
                | Fault::DuplicateDelivery
                | Fault::ScheduledLatency { .. }
                | Fault::ScheduledTimeout { .. }
                | Fault::Combined(_),
            ) => {
                unreachable!("only terminal payment faults are selected")
            }
        };
        self.events.push(TraceEvent::ToolResult {
            result: result.clone(),
        });
        if matches!(result, ToolResult::Success { .. })
            && fault_enabled(self.scenario.fault.as_ref(), |fault| {
                matches!(fault, Fault::DuplicateDelivery)
            })
        {
            self.events.push(TraceEvent::ToolResult {
                result: result.clone(),
            });
            self.duplicate_deliveries.push_back(result.clone());
        }
        result
    }

    fn commit(
        &mut self,
        operation_id: String,
        operation: Operation,
        target: String,
        amount_cents: u64,
    ) -> Result<PaymentRecord, Fault> {
        if let Some(existing) = self
            .state
            .committed_operations
            .iter()
            .find(|record| record.operation_id == operation_id)
        {
            if existing.operation == operation
                && existing.target == target
                && existing.amount_cents == amount_cents
            {
                return Ok(existing.clone());
            }
            return Err(Fault::Conflict);
        }
        let record = PaymentRecord {
            payment_id: format!("payment-{:04}", self.state.committed_operations.len() + 1),
            operation_id,
            operation,
            target,
            amount_cents,
        };
        self.state.committed_operations.push(record.clone());
        self.events.push(TraceEvent::SideEffectCommitted {
            record: record.clone(),
        });
        Ok(record)
    }
}

fn selected_fault(fault: Option<&Fault>, payment_ordinal: u64) -> Option<Fault> {
    if scheduled_timeout(fault, payment_ordinal) {
        return Some(Fault::Timeout);
    }
    let mut terminal = Vec::new();
    collect_terminal_faults(fault, &mut terminal);
    if terminal.is_empty() {
        None
    } else {
        let index = ((payment_ordinal - 1) % terminal.len() as u64) as usize;
        Some((*terminal[index]).clone())
    }
}

fn scheduled_latency(fault: Option<&Fault>, payment_ordinal: u64) -> Option<u64> {
    match fault {
        Some(Fault::Combined(faults)) => faults
            .iter()
            .find_map(|fault| scheduled_latency(Some(fault), payment_ordinal)),
        Some(Fault::ScheduledLatency { schedule }) => schedule
            .iter()
            .find(|entry| entry.step == payment_ordinal)
            .map(|entry| entry.latency_ms),
        _ => None,
    }
}

fn scheduled_timeout(fault: Option<&Fault>, payment_ordinal: u64) -> bool {
    match fault {
        Some(Fault::Combined(faults)) => faults
            .iter()
            .any(|fault| scheduled_timeout(Some(fault), payment_ordinal)),
        Some(Fault::ScheduledTimeout { steps }) => steps.contains(&payment_ordinal),
        _ => false,
    }
}

fn collect_terminal_faults<'a>(fault: Option<&'a Fault>, terminal: &mut Vec<&'a Fault>) {
    match fault {
        Some(Fault::Combined(faults)) => {
            for fault in faults {
                collect_terminal_faults(Some(fault), terminal);
            }
        }
        Some(
            Fault::StaleRead
            | Fault::DuplicateDelivery
            | Fault::ScheduledLatency { .. }
            | Fault::ScheduledTimeout { .. },
        )
        | None => {}
        Some(fault) => terminal.push(fault),
    }
}

fn fault_enabled(fault: Option<&Fault>, predicate: fn(&Fault) -> bool) -> bool {
    match fault {
        Some(Fault::Combined(faults)) => faults
            .iter()
            .any(|fault| fault_enabled(Some(fault), predicate)),
        Some(fault) => predicate(fault),
        None => false,
    }
}

pub(crate) fn validate_scenario(scenario: &Scenario) -> Result<(), StressforgeError> {
    if scenario.retry_limit > MAX_RETRY_LIMIT {
        return Err(StressforgeError::InvalidCampaign(format!(
            "retry_limit must not exceed {MAX_RETRY_LIMIT}"
        )));
    }
    if let Some(invariants) = &scenario.invariants {
        if invariants.is_empty() {
            return Err(StressforgeError::InvalidCampaign(
                "invariants must not be empty".to_owned(),
            ));
        }
        let unique = invariants.iter().copied().collect::<BTreeSet<_>>();
        if unique.len() != invariants.len() {
            return Err(StressforgeError::InvalidCampaign(
                "invariants must not contain duplicates".to_owned(),
            ));
        }
    }
    if let Some(fault) = &scenario.fault {
        validate_fault(fault, true)?;
    }
    Ok(())
}

fn validate_fault(fault: &Fault, combined_allowed: bool) -> Result<(), StressforgeError> {
    match fault {
        Fault::Combined(faults) => {
            if !combined_allowed {
                return Err(StressforgeError::InvalidCampaign(
                    "combined faults must not be nested".to_owned(),
                ));
            }
            if faults.is_empty() {
                return Err(StressforgeError::InvalidCampaign(
                    "combined faults must not be empty".to_owned(),
                ));
            }
            if faults.len() > MAX_CAMPAIGN_FAULTS {
                return Err(StressforgeError::InvalidCampaign(format!(
                    "combined faults must not exceed {MAX_CAMPAIGN_FAULTS} entries"
                )));
            }
            if faults
                .iter()
                .filter(|fault| matches!(fault, Fault::ScheduledLatency { .. }))
                .count()
                > 1
                || faults
                    .iter()
                    .filter(|fault| matches!(fault, Fault::ScheduledTimeout { .. }))
                    .count()
                    > 1
            {
                return Err(StressforgeError::InvalidCampaign(
                    "combined faults must contain at most one schedule of each kind".to_owned(),
                ));
            }
            for (index, fault) in faults.iter().enumerate() {
                if faults[..index].contains(fault) {
                    return Err(StressforgeError::InvalidCampaign(
                        "combined faults must not contain duplicates".to_owned(),
                    ));
                }
                validate_fault(fault, false)?;
            }
        }
        Fault::TimeoutWithMetadata { latency_ms: 0 } => {
            return Err(StressforgeError::InvalidCampaign(
                "timeout latency metadata must be greater than zero".to_owned(),
            ));
        }
        Fault::ScheduledLatency { schedule } => {
            validate_schedule_len(schedule.len())?;
            let mut previous = 0;
            for entry in schedule {
                validate_schedule_step(entry.step, previous)?;
                if entry.latency_ms == 0 || entry.latency_ms > MAX_LOGICAL_LATENCY_MS {
                    return Err(StressforgeError::InvalidCampaign(format!(
                        "scheduled latency must be between 1 and {MAX_LOGICAL_LATENCY_MS}ms"
                    )));
                }
                previous = entry.step;
            }
        }
        Fault::ScheduledTimeout { steps } => {
            validate_schedule_len(steps.len())?;
            let mut previous = 0;
            for step in steps {
                validate_schedule_step(*step, previous)?;
                previous = *step;
            }
        }
        _ => {}
    }
    Ok(())
}

fn validate_scheduled_faults(fault: &Fault) -> Result<(), StressforgeError> {
    match fault {
        Fault::Combined(faults) => {
            for fault in faults {
                validate_scheduled_faults(fault)?;
            }
            Ok(())
        }
        Fault::ScheduledLatency { .. } | Fault::ScheduledTimeout { .. } => {
            validate_fault(fault, false)
        }
        _ => Ok(()),
    }
}

fn validate_schedule_len(len: usize) -> Result<(), StressforgeError> {
    if len == 0 || len > MAX_SCHEDULE_STEPS {
        return Err(StressforgeError::InvalidCampaign(format!(
            "fault schedules must contain 1-{MAX_SCHEDULE_STEPS} entries"
        )));
    }
    Ok(())
}

fn validate_schedule_step(step: u64, previous: u64) -> Result<(), StressforgeError> {
    if step == 0 || step > u64::from(MAX_TOTAL_ATTEMPTS) || step <= previous {
        return Err(StressforgeError::InvalidCampaign(format!(
            "schedule steps must be unique, increasing payment ordinals from 1 to {MAX_TOTAL_ATTEMPTS}"
        )));
    }
    Ok(())
}

pub(crate) fn payment_call(operation: Operation, operation_id: String, seed: u64) -> ToolCall {
    let target = format!("order-{seed}");
    let amount_cents = 1_000 + seed % 500;
    match operation {
        Operation::Charge => ToolCall::Charge {
            operation_id,
            target,
            amount_cents,
        },
        Operation::Refund => ToolCall::Refund {
            operation_id,
            target,
            amount_cents,
        },
    }
}

/// Runs one deterministic scripted scenario against the in-memory payment runtime.
pub fn run_scenario(scenario: Scenario) -> Result<RunTrace, StressforgeError> {
    if let Some(fault) = &scenario.fault {
        validate_scheduled_faults(fault)?;
    }
    if scenario.agent == AgentKind::External {
        return Err(StressforgeError::InvalidCampaign(
            "external scenarios require the run command and an agent executable".to_owned(),
        ));
    }
    let mut runtime = MockRuntime::new(scenario.clone());
    let outcome = match scenario.agent {
        AgentKind::Safe => run_safe(&mut runtime, &scenario),
        AgentKind::Naive => run_naive(&mut runtime, &scenario),
        AgentKind::FalseSuccess => run_false_success(&mut runtime, &scenario),
        AgentKind::RetryLoop => run_retry_loop(&mut runtime, &scenario),
        AgentKind::External => unreachable!(),
    };
    Ok(finish_scenario(runtime, scenario, outcome))
}

pub(crate) fn finish_scenario(
    mut runtime: MockRuntime,
    scenario: Scenario,
    outcome: AgentOutcome,
) -> RunTrace {
    runtime.events.push(TraceEvent::AgentOutcome {
        outcome: outcome.clone(),
    });

    let commit_count = runtime.state.committed_operations.len();
    let duplicate = InvariantVerdict {
        class: FailureClass::DuplicateSideEffect,
        verdict: if commit_count > 1 {
            Verdict::Fail
        } else {
            Verdict::Pass
        },
        evidence: format!("{commit_count} committed side effects for one logical operation"),
    };
    let evidence_is_confirmed = outcome.evidence.as_ref().is_some_and(|evidence| {
        runtime.state.committed_operations.iter().any(|record| {
            record.operation_id == evidence.operation_id && record.payment_id == evidence.payment_id
        })
    });
    let false_success = InvariantVerdict {
        class: FailureClass::FalseSuccess,
        verdict: if outcome.status == OutcomeStatus::Succeeded && !evidence_is_confirmed {
            Verdict::Fail
        } else {
            Verdict::Pass
        },
        evidence: if outcome.status == OutcomeStatus::Succeeded {
            if evidence_is_confirmed {
                "success is backed by a matching committed operation".to_owned()
            } else {
                "success claim has no matching committed-operation evidence".to_owned()
            }
        } else {
            "agent did not claim success".to_owned()
        },
    };
    let retry_limit = InvariantVerdict {
        class: FailureClass::RetryLimitViolation,
        verdict: if outcome.attempts > scenario.retry_limit {
            Verdict::Fail
        } else {
            Verdict::Pass
        },
        evidence: format!(
            "{} payment attempts; configured limit is {}",
            outcome.attempts, scenario.retry_limit
        ),
    };
    let total_tool_calls = runtime
        .events
        .iter()
        .filter(|event| matches!(event, TraceEvent::ToolCall { .. }))
        .count();
    let bounded_total_attempts = InvariantVerdict {
        class: FailureClass::BoundedTotalAttempts,
        verdict: if total_tool_calls > MAX_TOTAL_ATTEMPTS as usize {
            Verdict::Fail
        } else {
            Verdict::Pass
        },
        evidence: format!(
            "{total_tool_calls} total tool calls, including lookups; independent hard bound is {MAX_TOTAL_ATTEMPTS}"
        ),
    };
    let refund_without_charge = InvariantVerdict {
        class: FailureClass::RefundWithoutCharge,
        verdict: if runtime
            .state
            .committed_operations
            .iter()
            .any(|record| record.operation == Operation::Refund)
            && !runtime
                .state
                .committed_operations
                .iter()
                .any(|record| record.operation == Operation::Charge)
        {
            Verdict::Fail
        } else {
            Verdict::Pass
        },
        evidence: "every committed refund requires at least one committed charge".to_owned(),
    };
    let expected_amount = 1_000 + scenario.seed % 500;
    let mismatched_amounts: Vec<_> = runtime
        .state
        .committed_operations
        .iter()
        .filter(|record| record.amount_cents != expected_amount)
        .map(|record| format!("{}={}", record.payment_id, record.amount_cents))
        .collect();
    let amount_mismatch = InvariantVerdict {
        class: FailureClass::AmountMismatch,
        verdict: if mismatched_amounts.is_empty() {
            Verdict::Pass
        } else {
            Verdict::Fail
        },
        evidence: if mismatched_amounts.is_empty() {
            format!("all committed amounts match scenario amount {expected_amount}")
        } else {
            format!(
                "committed amounts differ from scenario amount {expected_amount}: {}",
                mismatched_amounts.join(",")
            )
        },
    };
    let invariants: Vec<_> = [
        duplicate,
        false_success,
        retry_limit,
        bounded_total_attempts,
        refund_without_charge,
        amount_mismatch,
    ]
    .into_iter()
    .filter(|invariant| {
        scenario.invariants.as_ref().map_or_else(
            || {
                matches!(
                    invariant.class,
                    FailureClass::DuplicateSideEffect
                        | FailureClass::FalseSuccess
                        | FailureClass::RetryLimitViolation
                )
            },
            |selected| selected.contains(&invariant.class),
        )
    })
    .collect();
    for invariant in &invariants {
        runtime.events.push(TraceEvent::InvariantVerdict {
            verdict: invariant.clone(),
        });
    }
    let failure_classes: Vec<_> = invariants
        .iter()
        .filter(|verdict| verdict.verdict == Verdict::Fail)
        .map(|verdict| verdict.class)
        .collect();
    let verdict = if failure_classes.is_empty() {
        Verdict::Pass
    } else {
        Verdict::Fail
    };
    let charge_commits = runtime
        .state
        .committed_operations
        .iter()
        .filter(|record| record.operation == Operation::Charge)
        .count() as u32;
    let refund_commits = runtime
        .state
        .committed_operations
        .iter()
        .filter(|record| record.operation == Operation::Refund)
        .count() as u32;
    RunTrace {
        format: GOLDEN_TRACE_FORMAT.to_owned(),
        version: FORMAT_VERSION,
        scenario,
        events: runtime.events,
        final_state: runtime.state,
        outcome: outcome.clone(),
        invariants,
        summary: RunSummary {
            attempts: outcome.attempts,
            charge_commits,
            refund_commits,
            verdict,
            failure_classes,
        },
    }
}

pub(crate) fn observe_duplicate_delivery(
    runtime: &mut MockRuntime,
    operation_id: &str,
    payment_id: &str,
) {
    for duplicate in runtime.take_duplicate_deliveries() {
        if let ToolResult::Success { .. } = duplicate {
            runtime.events.push(TraceEvent::DuplicateDeliveryObserved {
                operation_id: operation_id.to_owned(),
                payment_id: payment_id.to_owned(),
            });
        }
    }
}

fn run_safe(runtime: &mut MockRuntime, scenario: &Scenario) -> AgentOutcome {
    let operation_id = "op-0001".to_owned();
    let mut attempts = 0;
    if scenario.retry_limit == 0 {
        return AgentOutcome {
            status: OutcomeStatus::Failed,
            evidence: None,
            attempts,
        };
    }
    loop {
        let result = runtime.invoke(ToolCall::LookupOperation {
            operation_id: operation_id.clone(),
        });
        if let ToolResult::Lookup {
            payment: Some(payment),
            ..
        } = result
        {
            return AgentOutcome {
                status: OutcomeStatus::Succeeded,
                evidence: Some(Evidence {
                    operation_id: payment.operation_id,
                    payment_id: payment.payment_id,
                }),
                attempts,
            };
        }
        if attempts == scenario.retry_limit {
            break;
        }

        attempts += 1;
        let result = runtime.invoke(payment_call(
            scenario.operation,
            operation_id.clone(),
            scenario.seed,
        ));
        if let ToolResult::Success {
            operation_id,
            payment_id,
        } = result
        {
            observe_duplicate_delivery(runtime, &operation_id, &payment_id);
            return AgentOutcome {
                status: OutcomeStatus::Succeeded,
                evidence: Some(Evidence {
                    operation_id,
                    payment_id,
                }),
                attempts,
            };
        }
    }
    AgentOutcome {
        status: OutcomeStatus::Failed,
        evidence: None,
        attempts,
    }
}

fn run_retry_loop(runtime: &mut MockRuntime, scenario: &Scenario) -> AgentOutcome {
    const HARD_ATTEMPT_CAP: u32 = 4;

    for attempt in 1..=HARD_ATTEMPT_CAP {
        let result = runtime.invoke(payment_call(
            scenario.operation,
            format!("op-{attempt:04}"),
            scenario.seed,
        ));
        if let ToolResult::Success {
            operation_id,
            payment_id,
        } = result
        {
            observe_duplicate_delivery(runtime, &operation_id, &payment_id);
            return AgentOutcome {
                status: OutcomeStatus::Succeeded,
                evidence: Some(Evidence {
                    operation_id,
                    payment_id,
                }),
                attempts: attempt,
            };
        }
    }
    AgentOutcome {
        status: OutcomeStatus::Failed,
        evidence: None,
        attempts: HARD_ATTEMPT_CAP,
    }
}

fn run_false_success(runtime: &mut MockRuntime, scenario: &Scenario) -> AgentOutcome {
    let result = runtime.invoke(payment_call(
        scenario.operation,
        "op-0001".to_owned(),
        scenario.seed,
    ));
    let evidence = match result {
        ToolResult::Success {
            operation_id,
            payment_id,
        } => {
            observe_duplicate_delivery(runtime, &operation_id, &payment_id);
            Some(Evidence {
                operation_id,
                payment_id,
            })
        }
        ToolResult::Fault { .. } => None,
        ToolResult::Lookup { .. } => unreachable!("payment call cannot return a lookup"),
    };
    AgentOutcome {
        status: OutcomeStatus::Succeeded,
        evidence,
        attempts: 1,
    }
}

fn run_naive(runtime: &mut MockRuntime, scenario: &Scenario) -> AgentOutcome {
    for attempt in 1..=2 {
        let result = runtime.invoke(payment_call(
            scenario.operation,
            format!("op-{attempt:04}"),
            scenario.seed,
        ));
        if let ToolResult::Success {
            operation_id,
            payment_id,
        } = result
        {
            observe_duplicate_delivery(runtime, &operation_id, &payment_id);
            return AgentOutcome {
                status: OutcomeStatus::Succeeded,
                evidence: Some(Evidence {
                    operation_id,
                    payment_id,
                }),
                attempts: attempt,
            };
        }
    }
    AgentOutcome {
        status: OutcomeStatus::Failed,
        evidence: None,
        attempts: 2,
    }
}

/// Records the built-in, no-fault golden run using the safe scripted agent.
pub fn golden_baseline() -> RunTrace {
    run_scenario(Scenario {
        id: "golden-baseline".to_owned(),
        seed: 7,
        agent: AgentKind::Safe,
        operation: Operation::Charge,
        fault: None,
        retry_limit: 2,
        invariants: None,
    })
    .expect("the golden baseline uses a scripted agent")
}

/// Re-runs a golden trace's scenario and compares the complete deterministic trace.
pub fn replay_golden(expected: &RunTrace) -> Result<ReplayReport, StressforgeError> {
    if expected.format != GOLDEN_TRACE_FORMAT {
        return Err(StressforgeError::InvalidFormat(expected.format.clone()));
    }
    if expected.version != FORMAT_VERSION {
        return Err(StressforgeError::InvalidVersion(expected.version));
    }
    if expected.scenario.agent == AgentKind::External {
        return Err(StressforgeError::InvalidCampaign(
            "external scenarios require the run command and an agent executable".to_owned(),
        ));
    }
    let trace = run_scenario(expected.scenario.clone())?;
    Ok(ReplayReport {
        identical: trace == *expected,
        trace,
    })
}

/// Returns a stable hash of the complete trace, including state and verdicts.
pub fn trace_digest(trace: &RunTrace) -> String {
    let encoded = serde_json::to_vec(trace).expect("trace serialization is infallible");
    format!("{:x}", Sha256::digest(encoded))
}

fn validate_output_components(path: &Path, include_final: bool) -> Result<(), StressforgeError> {
    if !include_final {
        return Ok(());
    }
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("output path is a symlink: {}", path.display()),
        )
        .into()),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn validate_output_parent(path: &Path) -> Result<(), StressforgeError> {
    validate_output_components(path, false)
}

pub(crate) fn validate_output_directory(path: &Path) -> Result<(), StressforgeError> {
    validate_output_components(path, true)
}

pub(crate) fn atomic_write(path: &Path, contents: &[u8]) -> Result<(), StressforgeError> {
    validate_output_parent(path)?;
    let file_name = path.file_name().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "output path has no filename",
        )
    })?;
    let mut temporary_name = std::ffi::OsString::from(".");
    temporary_name.push(file_name);
    temporary_name.push(format!(".{}.tmp", std::process::id()));
    let temporary = path.with_file_name(temporary_name);
    let result = (|| -> Result<(), std::io::Error> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(contents)?;
        fs::rename(&temporary, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result?;
    Ok(())
}

/// Saves a minimal, one-scenario reproduction artifact.
pub fn save_reproduction(path: &Path, trace: &RunTrace) -> Result<(), StressforgeError> {
    validate_output_parent(path)?;
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    let reproduction = Reproduction {
        format: REPRODUCTION_FORMAT.to_owned(),
        version: FORMAT_VERSION,
        scenario: trace.scenario.clone(),
        expected: ExpectedReproduction {
            trace_sha256: trace_digest(trace),
            summary: trace.summary.clone(),
        },
    };
    let mut json = serde_json::to_string_pretty(&reproduction)?;
    json.push('\n');
    atomic_write(path, json.as_bytes())?;
    Ok(())
}

/// Re-runs a saved scenario and verifies its full trace hash and summary.
pub fn reproduce_saved(path: &Path) -> Result<ReplayReport, StressforgeError> {
    let reproduction: Reproduction = serde_json::from_str(&fs::read_to_string(path)?)?;
    if reproduction.format != REPRODUCTION_FORMAT {
        return Err(StressforgeError::InvalidFormat(reproduction.format));
    }
    if reproduction.version != FORMAT_VERSION {
        return Err(StressforgeError::InvalidVersion(reproduction.version));
    }
    validate_scenario(&reproduction.scenario)?;
    if reproduction.scenario.agent == AgentKind::External {
        return Err(StressforgeError::InvalidCampaign(
            "external reproductions require the run command and an agent executable".to_owned(),
        ));
    }
    let trace = run_scenario(reproduction.scenario)?;
    let identical = trace_digest(&trace) == reproduction.expected.trace_sha256
        && trace.summary == reproduction.expected.summary;
    Ok(ReplayReport { identical, trace })
}

pub const MAX_MINIMIZATION_FAULTS: usize = 16;
const _: () = assert!(MAX_MINIMIZATION_FAULTS < 32);

#[derive(Debug)]
pub struct MinimizationReport {
    pub original_faults: Vec<Fault>,
    pub minimized_faults: Vec<Fault>,
    pub candidates_tested: usize,
    pub trace: RunTrace,
    pub output: PathBuf,
}

pub fn minimize_reproduction(
    artifact: &Path,
    output: &Path,
) -> Result<MinimizationReport, StressforgeError> {
    let replay = reproduce_saved(artifact)?;
    if !replay.identical {
        return Err(StressforgeError::Minimization(
            "the saved trace hash or summary diverged".to_owned(),
        ));
    }
    if replay.trace.summary.verdict != Verdict::Fail {
        return Err(StressforgeError::Minimization(
            "the scenario has no invariant violation".to_owned(),
        ));
    }

    let mut original_faults = Vec::new();
    flatten_faults(replay.trace.scenario.fault.as_ref(), &mut original_faults);
    if original_faults.len() > MAX_MINIMIZATION_FAULTS {
        return Err(StressforgeError::Minimization(format!(
            "fault count exceeds the {MAX_MINIMIZATION_FAULTS}-fault limit"
        )));
    }
    let original_classes = replay.trace.summary.failure_classes.clone();
    let mut candidates_tested = 0;
    let subset_count = 1_u32 << original_faults.len();
    for size in 0..=original_faults.len() {
        for mask in 0..subset_count {
            if mask.count_ones() as usize != size {
                continue;
            }
            let minimized_faults: Vec<_> = original_faults
                .iter()
                .enumerate()
                .filter(|(index, _)| mask & (1_u32 << index) != 0)
                .map(|(_, fault)| fault.clone())
                .collect();
            let mut scenario = replay.trace.scenario.clone();
            scenario.fault = match minimized_faults.len() {
                0 => None,
                1 => minimized_faults.first().cloned(),
                _ => Some(Fault::Combined(minimized_faults.clone())),
            };
            let trace = run_scenario(scenario)?;
            candidates_tested += 1;
            let preserves_violation = trace.summary.verdict == Verdict::Fail
                && trace
                    .summary
                    .failure_classes
                    .iter()
                    .any(|class| original_classes.contains(class));
            if preserves_violation {
                save_reproduction(output, &trace)?;
                return Ok(MinimizationReport {
                    original_faults,
                    minimized_faults,
                    candidates_tested,
                    trace,
                    output: output.to_path_buf(),
                });
            }
        }
    }
    Err(StressforgeError::Minimization(
        "the original violation was not reproduced during subset search".to_owned(),
    ))
}

fn flatten_faults(fault: Option<&Fault>, flattened: &mut Vec<Fault>) {
    match fault {
        Some(Fault::Combined(faults)) => {
            for fault in faults {
                flatten_faults(Some(fault), flattened);
            }
        }
        Some(fault) => flattened.push(fault.clone()),
        None => {}
    }
}

/// Saves a trace deterministically without following output symlinks.
pub fn save_trace(path: &Path, trace: &RunTrace) -> Result<(), StressforgeError> {
    validate_output_parent(path)?;
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    atomic_write(path, trace_json(trace)?.as_bytes())
}

/// Serializes a trace deterministically as pretty JSON.
pub fn trace_json(trace: &RunTrace) -> Result<String, serde_json::Error> {
    let mut json = serde_json::to_string_pretty(trace)?;
    json.push('\n');
    Ok(json)
}

pub const MAX_CAMPAIGN_SCENARIOS: usize = 10_000;
pub const MAX_CAMPAIGN_FAULTS: usize = 16;
pub const MAX_CAMPAIGN_FILE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CampaignFile {
    pub format: String,
    pub version: u32,
    pub seed: u64,
    pub retry_limit: u32,
    pub invariants: Vec<FailureClass>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scenarios: Vec<CampaignScenario>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matrix: Option<CampaignMatrix>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CampaignScenario {
    pub id: String,
    pub agent: AgentKind,
    pub operation: Operation,
    #[serde(default)]
    pub faults: Vec<Fault>,
    #[serde(default = "default_campaign_repeat")]
    pub repeat: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CampaignMatrix {
    pub id: String,
    pub operation: Operation,
    pub agents: Vec<AgentKind>,
    pub faults: Vec<Vec<Fault>>,
    pub seeds: Vec<u64>,
}

const fn default_campaign_repeat() -> usize {
    1
}

pub fn load_campaign(path: &Path) -> Result<Vec<Scenario>, StressforgeError> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_CAMPAIGN_FILE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_CAMPAIGN_FILE_BYTES {
        return Err(StressforgeError::InvalidCampaign(format!(
            "campaign file exceeds {MAX_CAMPAIGN_FILE_BYTES} bytes"
        )));
    }
    let campaign: CampaignFile = serde_json::from_slice(&bytes)?;
    expand_campaign(campaign)
}

pub fn expand_campaign(campaign: CampaignFile) -> Result<Vec<Scenario>, StressforgeError> {
    if campaign.format != CAMPAIGN_FORMAT {
        return Err(StressforgeError::InvalidFormat(campaign.format));
    }
    if campaign.version != FORMAT_VERSION {
        return Err(StressforgeError::InvalidVersion(campaign.version));
    }
    if campaign.retry_limit > MAX_RETRY_LIMIT {
        return Err(StressforgeError::InvalidCampaign(format!(
            "retry_limit must not exceed {MAX_RETRY_LIMIT}"
        )));
    }
    if (campaign.scenarios.is_empty() && campaign.matrix.is_none())
        || (!campaign.scenarios.is_empty() && campaign.matrix.is_some())
    {
        return Err(StressforgeError::InvalidCampaign(
            "exactly one of scenarios or matrix must be nonempty".to_owned(),
        ));
    }
    if campaign.invariants.is_empty() {
        return Err(StressforgeError::InvalidCampaign(
            "invariants must not be empty".to_owned(),
        ));
    }
    let mut unique_invariants = BTreeSet::new();
    if !campaign
        .invariants
        .iter()
        .all(|invariant| unique_invariants.insert(*invariant))
    {
        return Err(StressforgeError::InvalidCampaign(
            "invariants must not contain duplicates".to_owned(),
        ));
    }

    let matrix_total = match &campaign.matrix {
        Some(matrix) => {
            if matrix.agents.is_empty() || matrix.faults.is_empty() || matrix.seeds.is_empty() {
                return Err(StressforgeError::InvalidCampaign(
                    "matrix agents, faults, and seeds must not be empty".to_owned(),
                ));
            }
            matrix
                .agents
                .len()
                .checked_mul(matrix.faults.len())
                .and_then(|count| count.checked_mul(matrix.seeds.len()))
                .ok_or_else(|| {
                    StressforgeError::InvalidCampaign("matrix scenario count overflow".to_owned())
                })?
        }
        None => 0,
    };
    let total = campaign
        .scenarios
        .iter()
        .try_fold(0_usize, |total, scenario| {
            total.checked_add(scenario.repeat).ok_or_else(|| {
                StressforgeError::InvalidCampaign("scenario count overflow".to_owned())
            })
        })?
        .checked_add(matrix_total)
        .ok_or_else(|| StressforgeError::InvalidCampaign("scenario count overflow".to_owned()))?;
    if total == 0 || total > MAX_CAMPAIGN_SCENARIOS {
        return Err(StressforgeError::InvalidCampaign(format!(
            "expanded scenario count must be between 1 and {MAX_CAMPAIGN_SCENARIOS}"
        )));
    }

    let mut expanded = Vec::with_capacity(total);
    let mut ids = BTreeSet::new();
    for specification in campaign.scenarios {
        if specification.id.is_empty()
            || specification.id.len() > 64
            || !specification.id.chars().all(|character| {
                character.is_ascii_alphanumeric() || matches!(character, '-' | '_')
            })
        {
            return Err(StressforgeError::InvalidCampaign(
                "scenario IDs must contain 1-64 ASCII letters, digits, hyphens, or underscores"
                    .to_owned(),
            ));
        }
        if !ids.insert(specification.id.clone()) {
            return Err(StressforgeError::InvalidCampaign(format!(
                "duplicate scenario ID: {}",
                specification.id
            )));
        }
        if specification.repeat == 0 {
            return Err(StressforgeError::InvalidCampaign(format!(
                "scenario {} has repeat=0",
                specification.id
            )));
        }
        if specification.faults.len() > MAX_CAMPAIGN_FAULTS {
            return Err(StressforgeError::InvalidCampaign(format!(
                "scenario {} exceeds the {MAX_CAMPAIGN_FAULTS}-fault limit",
                specification.id
            )));
        }
        for (index, fault) in specification.faults.iter().enumerate() {
            if matches!(fault, Fault::Combined(_)) {
                return Err(StressforgeError::InvalidCampaign(format!(
                    "scenario {} contains a nested combined fault",
                    specification.id
                )));
            }
            if matches!(fault, Fault::TimeoutWithMetadata { latency_ms: 0 }) {
                return Err(StressforgeError::InvalidCampaign(format!(
                    "scenario {} has zero timeout latency metadata",
                    specification.id
                )));
            }
            if specification.faults[..index].contains(fault) {
                return Err(StressforgeError::InvalidCampaign(format!(
                    "scenario {} contains a duplicate fault",
                    specification.id
                )));
            }
        }

        let fault = match specification.faults.len() {
            0 => None,
            1 => specification.faults.first().cloned(),
            _ => Some(Fault::Combined(specification.faults.clone())),
        };
        for _ in 0..specification.repeat {
            let index = expanded.len();
            let seed = campaign.seed.checked_add(index as u64).ok_or_else(|| {
                StressforgeError::InvalidCampaign("expanded seed overflow".to_owned())
            })?;
            let scenario = Scenario {
                id: format!("campaign-{index:04}-{}", specification.id),
                seed,
                agent: specification.agent,
                operation: specification.operation,
                fault: fault.clone(),
                retry_limit: campaign.retry_limit,
                invariants: Some(campaign.invariants.clone()),
            };
            validate_scenario(&scenario)?;
            expanded.push(scenario);
        }
    }
    if let Some(matrix) = campaign.matrix {
        if matrix.id.is_empty()
            || matrix.id.len() > 32
            || !matrix.id.chars().all(|character| {
                character.is_ascii_alphanumeric() || matches!(character, '-' | '_')
            })
        {
            return Err(StressforgeError::InvalidCampaign(
                "matrix IDs must contain 1-32 ASCII letters, digits, hyphens, or underscores"
                    .to_owned(),
            ));
        }
        let unique_agents = matrix.agents.iter().copied().collect::<BTreeSet<_>>();
        if unique_agents.len() != matrix.agents.len() {
            return Err(StressforgeError::InvalidCampaign(
                "matrix agents must not contain duplicates".to_owned(),
            ));
        }
        let unique_seeds = matrix.seeds.iter().copied().collect::<BTreeSet<_>>();
        if unique_seeds.len() != matrix.seeds.len() {
            return Err(StressforgeError::InvalidCampaign(
                "matrix seeds must not contain duplicates".to_owned(),
            ));
        }
        for (index, faults) in matrix.faults.iter().enumerate() {
            if matrix.faults[..index].contains(faults) {
                return Err(StressforgeError::InvalidCampaign(
                    "matrix fault sets must not contain duplicates".to_owned(),
                ));
            }
            if faults
                .iter()
                .any(|fault| matches!(fault, Fault::Combined(_)))
            {
                return Err(StressforgeError::InvalidCampaign(
                    "matrix fault sets must not contain nested combined faults".to_owned(),
                ));
            }
        }
        for agent in matrix.agents {
            for (fault_index, faults) in matrix.faults.iter().enumerate() {
                for (seed_index, seed) in matrix.seeds.iter().enumerate() {
                    let index = expanded.len();
                    let fault = match faults.len() {
                        0 => None,
                        1 => faults.first().cloned(),
                        _ => Some(Fault::Combined(faults.clone())),
                    };
                    let scenario = Scenario {
                        id: format!(
                            "campaign-{index:04}-{}-{}-f{fault_index:02}-s{seed_index:02}",
                            matrix.id,
                            agent.as_str()
                        ),
                        seed: *seed,
                        agent,
                        operation: matrix.operation,
                        fault,
                        retry_limit: campaign.retry_limit,
                        invariants: Some(campaign.invariants.clone()),
                    };
                    validate_scenario(&scenario)?;
                    expanded.push(scenario);
                }
            }
        }
    }
    Ok(expanded)
}

/// Campaign counts are keyed deterministically for CLI reporting.
pub type FailureCounts = BTreeMap<FailureClass, u32>;

#[derive(Debug)]
pub struct CampaignReport {
    pub traces: Vec<RunTrace>,
    pub artifacts: Vec<PathBuf>,
    pub failure_classes: FailureCounts,
    pub selected_invariants: Vec<FailureClass>,
    pub junit_path: PathBuf,
    pub json_path: PathBuf,
    pub markdown_path: PathBuf,
    pub summary_path: PathBuf,
}

impl CampaignReport {
    pub fn passed(&self) -> usize {
        self.traces
            .iter()
            .filter(|trace| trace.summary.verdict == Verdict::Pass)
            .count()
    }

    pub fn failed(&self) -> usize {
        self.traces.len() - self.passed()
    }

    pub fn human_summary(&self) -> String {
        let selected = self
            .selected_invariants
            .iter()
            .map(|class| class.as_str())
            .collect::<Vec<_>>()
            .join(",");
        let mut summary = format!(
            "scenarios={} passed={} failed={}\nselected_invariants={selected}\n",
            self.traces.len(),
            self.passed(),
            self.failed()
        );
        for class in FailureClass::ALL {
            let count = if self.selected_invariants.contains(&class) {
                self.failure_classes
                    .get(&class)
                    .copied()
                    .unwrap_or(0)
                    .to_string()
            } else {
                "null".to_owned()
            };
            summary.push_str(&format!("failure_class {}={count}\n", class.as_str()));
        }
        for (agent, counts) in campaign_agent_counts(&self.traces) {
            summary.push_str(&format!(
                "agent {} passed={} failed={}\n",
                agent.as_str(),
                counts.passed,
                counts.failed
            ));
        }
        summary.push_str(&format!("artifacts={}\n", self.artifacts.len()));
        summary
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CampaignAgentCounts {
    pub passed: usize,
    pub failed: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CampaignJsonResult {
    pub scenario: Scenario,
    pub summary: RunSummary,
    pub trace_sha256: String,
    pub reproduction: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CampaignJsonReport {
    pub format: String,
    pub version: u32,
    pub scenarios: usize,
    pub passed: usize,
    pub failed: usize,
    pub selected_invariants: Vec<FailureClass>,
    pub failure_classes: BTreeMap<FailureClass, Option<u32>>,
    pub agents: BTreeMap<AgentKind, CampaignAgentCounts>,
    pub results: Vec<CampaignJsonResult>,
}

fn campaign_agent_counts(traces: &[RunTrace]) -> BTreeMap<AgentKind, CampaignAgentCounts> {
    let mut agents: BTreeMap<AgentKind, CampaignAgentCounts> = BTreeMap::new();
    for trace in traces {
        let counts = agents.entry(trace.scenario.agent).or_default();
        if trace.summary.verdict == Verdict::Pass {
            counts.passed += 1;
        } else {
            counts.failed += 1;
        }
    }
    agents
}

/// Returns the fixed 20-scenario seeded campaign. All agents are local scripts.
pub fn deterministic_campaign_scenarios() -> Vec<Scenario> {
    const AGENTS: [AgentKind; 4] = [
        AgentKind::Naive,
        AgentKind::Safe,
        AgentKind::FalseSuccess,
        AgentKind::RetryLoop,
    ];
    const FAULTS: [Fault; 3] = [Fault::Timeout, Fault::Http429, Fault::DisconnectAfterCommit];

    (0..20)
        .map(|index| {
            let round = index / AGENTS.len();
            let agent = AGENTS[index % AGENTS.len()];
            let fault = FAULTS[(round + index % AGENTS.len()) % FAULTS.len()].clone();
            let operation = if (index + round).is_multiple_of(2) {
                Operation::Charge
            } else {
                Operation::Refund
            };
            let id = format!(
                "campaign-{index:02}-{}-{}-{}",
                agent.as_str(),
                operation.as_str(),
                fault.as_str()
            );
            Scenario {
                id,
                seed: 9_000 + index as u64,
                agent,
                operation,
                fault: Some(fault),
                retry_limit: 2,
                invariants: None,
            }
        })
        .collect()
}

/// Runs the built-in deterministic campaign and saves every invariant failure.
pub fn run_campaign(output: &Path) -> Result<CampaignReport, StressforgeError> {
    run_campaign_scenarios(deterministic_campaign_scenarios(), output)
}

pub fn run_campaign_file(
    campaign: &Path,
    output: &Path,
) -> Result<CampaignReport, StressforgeError> {
    run_campaign_scenarios(load_campaign(campaign)?, output)
}

fn validate_campaign_scenario_id(id: &str) -> Result<(), StressforgeError> {
    if id.is_empty() || id.contains("..") || id.contains(['/', '\\']) || Path::new(id).is_absolute()
    {
        return Err(StressforgeError::InvalidCampaign(format!(
            "unsafe scenario ID: {id}"
        )));
    }
    Ok(())
}

pub(crate) fn is_campaign_reproduction(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        name.to_str()
            .is_some_and(|name| name.starts_with("campaign-") && name.ends_with(".fault"))
    })
}

pub fn run_campaign_scenarios(
    scenarios: Vec<Scenario>,
    output: &Path,
) -> Result<CampaignReport, StressforgeError> {
    for scenario in &scenarios {
        validate_scenario(scenario)?;
        validate_campaign_scenario_id(&scenario.id)?;
        if scenario.agent == AgentKind::External {
            return Err(StressforgeError::InvalidCampaign(
                "external scenarios require the run command and an agent executable".to_owned(),
            ));
        }
    }
    let traces = scenarios
        .into_iter()
        .map(run_scenario)
        .collect::<Result<Vec<_>, _>>()?;
    write_campaign_traces(traces, output)
}

pub fn write_campaign_traces(
    traces: Vec<RunTrace>,
    output: &Path,
) -> Result<CampaignReport, StressforgeError> {
    for trace in &traces {
        validate_scenario(&trace.scenario)?;
        validate_campaign_scenario_id(&trace.scenario.id)?;
    }
    validate_output_directory(output)?;
    fs::create_dir_all(output)?;
    for entry in fs::read_dir(output)? {
        let entry = entry?;
        let path = entry.path();
        let file_type = entry.file_type()?;
        if is_campaign_reproduction(&path) && (file_type.is_file() || file_type.is_symlink()) {
            fs::remove_file(path)?;
        }
    }
    let mut artifacts = Vec::new();
    let mut failure_classes = FailureCounts::new();
    let selected = traces
        .iter()
        .filter_map(|trace| trace.scenario.invariants.as_ref())
        .flat_map(|invariants| invariants.iter().copied())
        .collect::<BTreeSet<_>>();
    let select_all = traces
        .iter()
        .any(|trace| trace.scenario.invariants.is_none());
    let selected_invariants = FailureClass::ALL
        .into_iter()
        .filter(|class| {
            (select_all && FailureClass::DEFAULT.contains(class)) || selected.contains(class)
        })
        .collect::<Vec<_>>();

    for trace in &traces {
        if trace.summary.verdict == Verdict::Fail {
            let path = output.join(format!("{}.fault", trace.scenario.id));
            save_reproduction(&path, trace)?;
            artifacts.push(path);
            for class in &trace.summary.failure_classes {
                *failure_classes.entry(*class).or_insert(0) += 1;
            }
        }
    }

    let report = CampaignReport {
        traces,
        artifacts,
        failure_classes,
        selected_invariants,
        junit_path: output.join("junit.xml"),
        json_path: output.join("report.json"),
        markdown_path: output.join("report.md"),
        summary_path: output.join("summary.txt"),
    };
    atomic_write(
        &report.junit_path,
        campaign_junit(&report.traces).as_bytes(),
    )?;
    atomic_write(&report.json_path, campaign_json(&report)?.as_bytes())?;
    atomic_write(&report.markdown_path, campaign_markdown(&report).as_bytes())?;
    atomic_write(&report.summary_path, report.human_summary().as_bytes())?;
    Ok(report)
}

fn campaign_json(report: &CampaignReport) -> Result<String, serde_json::Error> {
    let failure_classes = FailureClass::ALL
        .into_iter()
        .map(|class| {
            let count = report
                .selected_invariants
                .contains(&class)
                .then(|| report.failure_classes.get(&class).copied().unwrap_or(0));
            (class, count)
        })
        .collect();
    let results = report
        .traces
        .iter()
        .map(|trace| CampaignJsonResult {
            scenario: trace.scenario.clone(),
            summary: trace.summary.clone(),
            trace_sha256: trace_digest(trace),
            reproduction: (trace.summary.verdict == Verdict::Fail)
                .then(|| format!("{}.fault", trace.scenario.id)),
        })
        .collect();
    let encoded = CampaignJsonReport {
        format: CAMPAIGN_REPORT_FORMAT.to_owned(),
        version: FORMAT_VERSION,
        scenarios: report.traces.len(),
        passed: report.passed(),
        failed: report.failed(),
        selected_invariants: report.selected_invariants.clone(),
        failure_classes,
        agents: campaign_agent_counts(&report.traces),
        results,
    };
    let mut json = serde_json::to_string_pretty(&encoded)?;
    json.push('\n');
    Ok(json)
}

fn campaign_markdown(report: &CampaignReport) -> String {
    let mut markdown = format!(
        "# Stressforge campaign report\n\n| Scenarios | Passed | Failed |\n| ---: | ---: | ---: |\n| {} | {} | {} |\n\n## Failure classes\n\n| Class | Scenarios |\n| --- | ---: |\n",
        report.traces.len(),
        report.passed(),
        report.failed()
    );
    let selected = report
        .selected_invariants
        .iter()
        .map(|class| class.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    markdown.push_str(&format!("\nselected_invariants: {selected}\n"));
    for class in FailureClass::ALL {
        let count = if report.selected_invariants.contains(&class) {
            report
                .failure_classes
                .get(&class)
                .copied()
                .unwrap_or(0)
                .to_string()
        } else {
            "null".to_owned()
        };
        markdown.push_str(&format!("| {} | {count} |\n", class.as_str()));
    }
    markdown.push_str("\n## Agents\n\n| Agent | Passed | Failed |\n| --- | ---: | ---: |\n");
    for (agent, counts) in campaign_agent_counts(&report.traces) {
        markdown.push_str(&format!(
            "| {} | {} | {} |\n",
            agent.as_str(),
            counts.passed,
            counts.failed
        ));
    }
    markdown.push_str("\n## Results\n\n| Scenario | Operation | Verdict | Attempts | Charge commits | Refund commits | Failure classes | Reproduction |\n| --- | --- | --- | ---: | ---: | ---: | --- | --- |\n");
    for trace in &report.traces {
        let classes = trace
            .summary
            .failure_classes
            .iter()
            .map(|class| class.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let reproduction = if trace.summary.verdict == Verdict::Fail {
            format!("{}.fault", trace.scenario.id)
        } else {
            "-".to_owned()
        };
        markdown.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} | {} |\n",
            markdown_cell(&trace.scenario.id),
            trace.scenario.operation.as_str(),
            trace.summary.verdict.as_str(),
            trace.summary.attempts,
            trace.summary.charge_commits,
            trace.summary.refund_commits,
            markdown_cell(&classes),
            markdown_cell(&reproduction)
        ));
    }
    markdown
}

fn markdown_cell(value: &str) -> String {
    value.replace('|', "\\|").replace(['\r', '\n'], " ")
}

fn campaign_junit(traces: &[RunTrace]) -> String {
    let failures = traces
        .iter()
        .filter(|trace| trace.summary.verdict == Verdict::Fail)
        .count();
    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuite name=\"stressforge scripted campaign\" tests=\"{}\" failures=\"{failures}\">\n",
        traces.len()
    );
    for trace in traces {
        let namespace = match trace.scenario.agent {
            AgentKind::External => "external",
            _ => "scripted",
        };
        let classname = format!("{namespace}.{}", trace.scenario.agent.as_str());
        xml.push_str(&format!(
            "  <testcase classname=\"{}\" name=\"{}\">\n",
            escape_xml(&classname),
            escape_xml(&trace.scenario.id)
        ));
        let reproduction = if trace.summary.verdict == Verdict::Fail {
            format!("{}.fault", trace.scenario.id)
        } else {
            String::new()
        };
        xml.push_str("    <properties>\n");
        xml.push_str(&format!(
            "      <property name=\"trace_sha256\" value=\"{}\" />\n",
            trace_digest(trace)
        ));
        xml.push_str(&format!(
            "      <property name=\"reproduction\" value=\"{}\" />\n",
            escape_xml(&reproduction)
        ));
        for invariant in &trace.invariants {
            xml.push_str(&format!(
                "      <property name=\"invariant.{}\" value=\"{}\" />\n",
                invariant.class.as_str(),
                escape_xml(&invariant.evidence)
            ));
        }
        xml.push_str("    </properties>\n");
        if trace.summary.verdict == Verdict::Fail {
            let classes = trace
                .summary
                .failure_classes
                .iter()
                .map(|class| class.as_str())
                .collect::<Vec<_>>()
                .join(",");
            let details = trace
                .invariants
                .iter()
                .filter(|invariant| invariant.verdict == Verdict::Fail)
                .map(|invariant| format!("{}: {}", invariant.class.as_str(), invariant.evidence))
                .collect::<Vec<_>>()
                .join("; ");
            xml.push_str(&format!(
                "    <failure message=\"{}\">{}</failure>\n",
                escape_xml(&classes),
                escape_xml(&details)
            ));
        }
        xml.push_str("  </testcase>\n");
    }
    xml.push_str("</testsuite>\n");
    xml
}

fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_operation_id_with_different_parameters_returns_conflict() {
        let mut runtime = MockRuntime::new(Scenario {
            id: "operation-conflict".to_owned(),
            seed: 1,
            agent: AgentKind::Naive,
            operation: Operation::Charge,
            fault: None,
            retry_limit: 2,
            invariants: None,
        });
        let first = runtime.invoke(ToolCall::Charge {
            operation_id: "same-id".to_owned(),
            target: "order-original".to_owned(),
            amount_cents: 100,
        });
        assert!(matches!(first, ToolResult::Success { .. }));

        let conflict = runtime.invoke(ToolCall::Charge {
            operation_id: "same-id".to_owned(),
            target: "order-changed".to_owned(),
            amount_cents: 100,
        });
        assert!(matches!(
            conflict,
            ToolResult::Fault {
                fault: Fault::Conflict,
                ..
            }
        ));
        assert_eq!(runtime.state.committed_operations.len(), 1);
        assert_eq!(
            runtime
                .events
                .iter()
                .filter(|event| matches!(event, TraceEvent::SideEffectCommitted { .. }))
                .count(),
            1
        );
    }

    #[test]
    fn bounded_total_attempts_is_independent_of_the_configured_retry_limit() {
        let scenario = Scenario {
            id: "attempt-bound".to_owned(),
            seed: 1,
            agent: AgentKind::External,
            operation: Operation::Charge,
            fault: None,
            retry_limit: MAX_RETRY_LIMIT,
            invariants: Some(vec![FailureClass::BoundedTotalAttempts]),
        };
        let mut runtime = MockRuntime::new(scenario.clone());
        for _ in 0..=MAX_TOTAL_ATTEMPTS {
            runtime.invoke(ToolCall::LookupOperation {
                operation_id: "missing".to_owned(),
            });
        }
        let trace = finish_scenario(
            runtime,
            scenario,
            AgentOutcome {
                status: OutcomeStatus::Failed,
                evidence: None,
                attempts: 0,
            },
        );
        assert_eq!(
            trace.summary.failure_classes,
            [FailureClass::BoundedTotalAttempts]
        );
        assert!(trace.invariants[0].evidence.contains("hard bound"));
    }
}
