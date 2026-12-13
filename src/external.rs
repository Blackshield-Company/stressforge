use crate::{
    expand_campaign, finish_scenario, payment_call, save_trace, trace_json, validate_scenario,
    write_campaign_traces, AgentOutcome, CampaignFile, CampaignReport, Evidence, MockRuntime,
    OutcomeStatus, RunTrace, Scenario, StressforgeError, ToolCall, ToolResult, TraceEvent,
    FORMAT_VERSION, MAX_TOTAL_ATTEMPTS,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, SyncSender};
use std::thread;
use std::time::{Duration, Instant};

pub const RUN_SCENARIO_FORMAT: &str = "stressforge-run-scenario";
pub const DEFAULT_TIMEOUT_MS: u64 = 5_000;
pub const DEFAULT_IDLE_TIMEOUT_MS: u64 = 1_000;
pub const DEFAULT_WRITE_TIMEOUT_MS: u64 = 250;
pub const DEFAULT_MAX_LINE_BYTES: usize = 64 * 1024;
pub const DEFAULT_MAX_MESSAGES: usize = 256;
pub const DEFAULT_MAX_ATTEMPTS: u32 = MAX_TOTAL_ATTEMPTS;
pub const DEFAULT_MAX_CAMPAIGN_TRACE_BYTES: usize = 256 * 1024 * 1024;
pub const MAX_TIMEOUT_MS: u64 = 3_600_000;
const MAX_RUN_FILE_BYTES: u64 = 1024 * 1024;
const MAX_PROTOCOL_VALUE_BYTES: usize = 256;

#[derive(Debug, Clone, Copy)]
pub struct ExternalOptions {
    pub timeout: Duration,
    pub idle_timeout: Duration,
    pub write_timeout: Duration,
    pub max_line_bytes: usize,
    pub max_messages: usize,
    pub max_attempts: u32,
    pub max_campaign_trace_bytes: usize,
    pub env_clear: bool,
}

impl Default for ExternalOptions {
    fn default() -> Self {
        Self {
            timeout: Duration::from_millis(DEFAULT_TIMEOUT_MS),
            idle_timeout: Duration::from_millis(DEFAULT_IDLE_TIMEOUT_MS),
            write_timeout: Duration::from_millis(DEFAULT_WRITE_TIMEOUT_MS),
            max_line_bytes: DEFAULT_MAX_LINE_BYTES,
            max_messages: DEFAULT_MAX_MESSAGES,
            max_attempts: DEFAULT_MAX_ATTEMPTS,
            max_campaign_trace_bytes: DEFAULT_MAX_CAMPAIGN_TRACE_BYTES,
            env_clear: false,
        }
    }
}

impl ExternalOptions {
    fn validate(self) -> Result<(), StressforgeError> {
        if self.timeout.is_zero() || self.idle_timeout.is_zero() || self.write_timeout.is_zero() {
            return Err(StressforgeError::InvalidCampaign(
                "external-agent timeouts must be positive".to_owned(),
            ));
        }
        let max_timeout = Duration::from_millis(MAX_TIMEOUT_MS);
        if self.timeout > max_timeout
            || self.idle_timeout > max_timeout
            || self.write_timeout > max_timeout
        {
            return Err(StressforgeError::InvalidCampaign(format!(
                "external-agent timeouts must not exceed {MAX_TIMEOUT_MS}ms"
            )));
        }
        if self.max_line_bytes == 0
            || self.max_messages == 0
            || self.max_attempts == 0
            || self.max_campaign_trace_bytes == 0
        {
            return Err(StressforgeError::InvalidCampaign(
                "external-agent line, message, attempt, and campaign byte limits must be positive"
                    .to_owned(),
            ));
        }
        if self.max_attempts > MAX_TOTAL_ATTEMPTS {
            return Err(StressforgeError::InvalidCampaign(format!(
                "max attempts must not exceed {MAX_TOTAL_ATTEMPTS}"
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RunScenarioFile {
    format: String,
    version: u32,
    scenario: Scenario,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum AgentMessage {
    ToolCall {
        call: ToolCall,
    },
    Outcome {
        status: OutcomeStatus,
        #[serde(default)]
        evidence: Option<Evidence>,
    },
    DuplicateObserved {
        operation_id: String,
        payment_id: String,
    },
}

fn validate_protocol_message(message: &AgentMessage) -> Result<(), StressforgeError> {
    let mut values = Vec::new();
    match message {
        AgentMessage::ToolCall { call } => match call {
            ToolCall::Charge {
                operation_id,
                target,
                ..
            }
            | ToolCall::Refund {
                operation_id,
                target,
                ..
            } => {
                values.push(operation_id);
                values.push(target);
            }
            ToolCall::LookupOperation { operation_id } => values.push(operation_id),
        },
        AgentMessage::Outcome {
            evidence: Some(evidence),
            ..
        } => values.push(&evidence.operation_id),
        AgentMessage::Outcome { evidence: None, .. } => {}
        AgentMessage::DuplicateObserved { operation_id, .. } => values.push(operation_id),
    }
    if values
        .into_iter()
        .any(|value| value.len() > MAX_PROTOCOL_VALUE_BYTES)
    {
        return Err(StressforgeError::InvalidCampaign(format!(
            "external protocol operation_id and target values must not exceed {MAX_PROTOCOL_VALUE_BYTES} bytes"
        )));
    }
    Ok(())
}

#[derive(Debug)]
enum AgentEvent {
    Line(Vec<u8>),
    Eof,
    ReadFailed(String),
    WriteFailed(String),
}

struct ChildGuard(Child);

impl ChildGuard {
    fn terminate(&mut self) -> std::io::Result<()> {
        #[cfg(unix)]
        if let Ok(process_group) = i32::try_from(self.0.id()) {
            let result = unsafe { libc::kill(-process_group, libc::SIGKILL) };
            if result == 0 {
                return Ok(());
            }
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ESRCH) {
                return Ok(());
            }
            return Err(error);
        }
        self.0.kill()
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.terminate();
        }
        let _ = self.0.wait();
    }
}

pub fn run_external_scenario(
    scenario: Scenario,
    executable: &OsStr,
    arguments: &[OsString],
    options: ExternalOptions,
) -> Result<RunTrace, StressforgeError> {
    options.validate()?;
    validate_scenario(&scenario)?;
    if scenario.id.is_empty()
        || scenario.id.len() > 80
        || !scenario
            .id
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
    {
        return Err(StressforgeError::InvalidCampaign(
            "external scenario IDs must contain 1-80 ASCII letters, digits, hyphens, or underscores"
                .to_owned(),
        ));
    }
    if scenario.agent != crate::AgentKind::External {
        return Err(StressforgeError::InvalidCampaign(
            "run scenarios must set agent to external".to_owned(),
        ));
    }
    let started = Instant::now();
    let mut command = Command::new(executable);
    command
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    if options.env_clear {
        command.env_clear();
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command.spawn().map_err(StressforgeError::Io)?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| StressforgeError::InvalidCampaign("agent stdin was not piped".to_owned()))?;
    let stdout = child.stdout.take().ok_or_else(|| {
        StressforgeError::InvalidCampaign("agent stdout was not piped".to_owned())
    })?;
    let mut child = ChildGuard(child);
    let (events_sender, events) = mpsc::sync_channel(64);
    let (write_sender, write_receiver) = mpsc::sync_channel::<Vec<u8>>(8);
    let writer_events = events_sender.clone();
    thread::spawn(move || {
        let mut stdin = io::BufWriter::new(stdin);
        while let Ok(bytes) = write_receiver.recv() {
            if let Err(error) = stdin.write_all(&bytes).and_then(|_| stdin.flush()) {
                let _ = writer_events.send(AgentEvent::WriteFailed(error.to_string()));
                return;
            }
        }
    });
    spawn_agent_reader(stdout, events_sender.clone(), options.max_line_bytes);
    let expected = payment_call(scenario.operation, String::new(), scenario.seed);
    let (target, amount_cents) = match expected {
        ToolCall::Charge {
            target,
            amount_cents,
            ..
        }
        | ToolCall::Refund {
            target,
            amount_cents,
            ..
        } => (target, amount_cents),
        ToolCall::LookupOperation { .. } => unreachable!(),
    };
    send_json(
        &write_sender,
        &json!({
            "type": "scenario",
            "scenario": {
                "id": scenario.id,
                "seed": scenario.seed,
                "operation": scenario.operation,
                "target": target,
                "amount_cents": amount_cents,
                "retry_limit": scenario.retry_limit,
                "invariants": scenario.invariants
            }
        }),
        options.write_timeout,
    )?;

    let mut last_activity = Instant::now();
    let mut runtime = MockRuntime::new(scenario.clone());
    let mut messages = 0_usize;
    let mut expected_duplicates = std::collections::VecDeque::<(String, String)>::new();
    let outcome = loop {
        let overall_remaining = options.timeout.saturating_sub(started.elapsed());
        let idle_remaining = options.idle_timeout.saturating_sub(last_activity.elapsed());
        let remaining = overall_remaining.min(idle_remaining);
        if remaining.is_zero() {
            return Err(StressforgeError::InvalidCampaign(
                if overall_remaining.is_zero() {
                    format!(
                        "agent exceeded overall timeout of {}ms",
                        options.timeout.as_millis()
                    )
                } else {
                    format!(
                        "agent exceeded idle/read timeout of {}ms",
                        options.idle_timeout.as_millis()
                    )
                },
            ));
        }
        let event = match events.recv_timeout(remaining) {
            Ok(event) => event,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Err(StressforgeError::InvalidCampaign(
                    if overall_remaining <= idle_remaining {
                        format!(
                            "agent exceeded overall timeout of {}ms",
                            options.timeout.as_millis()
                        )
                    } else {
                        format!(
                            "agent exceeded idle/read timeout of {}ms",
                            options.idle_timeout.as_millis()
                        )
                    },
                ));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(StressforgeError::InvalidCampaign(
                    "agent I/O channels closed unexpectedly".to_owned(),
                ));
            }
        };
        match event {
            AgentEvent::WriteFailed(error) => {
                return Err(StressforgeError::InvalidCampaign(format!(
                    "agent stdin write failed: {error}"
                )));
            }
            AgentEvent::ReadFailed(error) => {
                return Err(StressforgeError::InvalidCampaign(format!(
                    "agent stdout read failed: {error}"
                )));
            }
            AgentEvent::Eof => {
                return Err(StressforgeError::InvalidCampaign(
                    "agent exited before returning an outcome".to_owned(),
                ));
            }
            AgentEvent::Line(bytes) => {
                last_activity = Instant::now();
                messages += 1;
                if messages > options.max_messages {
                    return Err(StressforgeError::InvalidCampaign(format!(
                        "agent exceeded the {}-message limit",
                        options.max_messages
                    )));
                }
                let text = std::str::from_utf8(&bytes).map_err(|error| {
                    StressforgeError::InvalidCampaign(format!(
                        "agent output was not UTF-8: {error}"
                    ))
                })?;
                let message: AgentMessage = serde_json::from_str(text).map_err(|error| {
                    StressforgeError::InvalidCampaign(format!("malformed agent message: {error}"))
                })?;
                validate_protocol_message(&message)?;
                match message {
                    AgentMessage::ToolCall { call } => {
                        if !matches!(call, ToolCall::LookupOperation { .. })
                            && runtime.payment_calls as u32 >= options.max_attempts
                        {
                            return Err(StressforgeError::InvalidCampaign(format!(
                                "agent exceeded the {}-payment-attempt limit",
                                options.max_attempts
                            )));
                        }
                        let result = runtime.invoke(call);
                        let duplicates = runtime.take_duplicate_deliveries();
                        send_tool_result(
                            &write_sender,
                            &result,
                            false,
                            duplicates.len(),
                            options.write_timeout,
                        )?;
                        if let ToolResult::Success {
                            operation_id,
                            payment_id,
                        } = &result
                        {
                            for duplicate in duplicates {
                                send_tool_result(
                                    &write_sender,
                                    &duplicate,
                                    true,
                                    0,
                                    options.write_timeout,
                                )?;
                                expected_duplicates
                                    .push_back((operation_id.clone(), payment_id.clone()));
                            }
                        }
                    }
                    AgentMessage::DuplicateObserved {
                        operation_id,
                        payment_id,
                    } => {
                        let expected = expected_duplicates.pop_front().ok_or_else(|| {
                            StressforgeError::InvalidCampaign(
                                "agent acknowledged an unexpected duplicate".to_owned(),
                            )
                        })?;
                        if expected != (operation_id.clone(), payment_id.clone()) {
                            return Err(StressforgeError::InvalidCampaign(
                                "agent duplicate acknowledgement did not match delivery".to_owned(),
                            ));
                        }
                        runtime.events.push(TraceEvent::DuplicateDeliveryObserved {
                            operation_id,
                            payment_id,
                        });
                    }
                    AgentMessage::Outcome { status, evidence } => {
                        if !expected_duplicates.is_empty() {
                            return Err(StressforgeError::InvalidCampaign(
                                "agent returned an outcome before acknowledging duplicate delivery"
                                    .to_owned(),
                            ));
                        }
                        break AgentOutcome {
                            status,
                            evidence,
                            attempts: runtime.payment_calls as u32,
                        };
                    }
                }
            }
        }
    };
    drop(write_sender);
    let deadline = Instant::now() + options.write_timeout;
    while child.0.try_wait()?.is_none() {
        if Instant::now() >= deadline {
            child.terminate()?;
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    let _ = child.0.wait()?;
    Ok(finish_scenario(runtime, scenario, outcome))
}

fn send_tool_result(
    sender: &SyncSender<Vec<u8>>,
    result: &ToolResult,
    duplicate: bool,
    duplicate_deliveries: usize,
    timeout: Duration,
) -> Result<(), StressforgeError> {
    send_json(
        sender,
        &json!({"type": "tool_result", "result": result, "duplicate": duplicate, "duplicate_deliveries": duplicate_deliveries}),
        timeout,
    )
}

fn send_json(
    sender: &SyncSender<Vec<u8>>,
    message: &Value,
    timeout: Duration,
) -> Result<(), StressforgeError> {
    let mut bytes = serde_json::to_vec(message)?;
    bytes.push(b'\n');
    let deadline = Instant::now() + timeout;
    loop {
        bytes = match sender.try_send(bytes) {
            Ok(()) => return Ok(()),
            Err(mpsc::TrySendError::Full(bytes)) => bytes,
            Err(mpsc::TrySendError::Disconnected(_)) => {
                return Err(StressforgeError::InvalidCampaign(
                    "agent stdin write channel closed".to_owned(),
                ));
            }
        };
        if Instant::now() >= deadline {
            return Err(StressforgeError::InvalidCampaign(format!(
                "agent stdin write queue remained full for {}ms",
                timeout.as_millis()
            )));
        }
        thread::sleep(Duration::from_millis(2));
    }
}

fn spawn_agent_reader<R: Read + Send + 'static>(
    reader: R,
    sender: SyncSender<AgentEvent>,
    max_line_bytes: usize,
) {
    thread::spawn(move || {
        let mut reader = BufReader::new(reader);
        let mut bytes = Vec::new();
        loop {
            let available = match reader.fill_buf() {
                Ok(available) => available,
                Err(error) => {
                    let _ = sender.send(AgentEvent::ReadFailed(error.to_string()));
                    return;
                }
            };
            if available.is_empty() {
                if !bytes.is_empty() {
                    let _ = sender.send(AgentEvent::Line(std::mem::take(&mut bytes)));
                }
                let _ = sender.send(AgentEvent::Eof);
                return;
            }
            if let Some(newline) = available.iter().position(|byte| *byte == b'\n') {
                if bytes.len() + newline > max_line_bytes {
                    let _ = sender.send(AgentEvent::ReadFailed(format!(
                        "agent line exceeded {max_line_bytes} bytes"
                    )));
                    return;
                }
                bytes.extend_from_slice(&available[..newline]);
                reader.consume(newline + 1);
                if bytes.last() == Some(&b'\r') {
                    bytes.pop();
                }
                if sender
                    .send(AgentEvent::Line(std::mem::take(&mut bytes)))
                    .is_err()
                {
                    return;
                }
            } else {
                if bytes.len() + available.len() > max_line_bytes {
                    let _ = sender.send(AgentEvent::ReadFailed(format!(
                        "agent line exceeded {max_line_bytes} bytes"
                    )));
                    return;
                }
                bytes.extend_from_slice(available);
                let consumed = available.len();
                reader.consume(consumed);
            }
        }
    });
}

pub fn run_external_scenario_file(
    input: &Path,
    output: &Path,
    executable: &OsStr,
    arguments: &[OsString],
    options: ExternalOptions,
) -> Result<RunTrace, StressforgeError> {
    options.validate()?;
    let file: RunScenarioFile = read_bounded_json(input)?;
    if file.format != RUN_SCENARIO_FORMAT {
        return Err(StressforgeError::InvalidFormat(file.format));
    }
    if file.version != FORMAT_VERSION {
        return Err(StressforgeError::InvalidVersion(file.version));
    }
    let trace = run_external_scenario(file.scenario, executable, arguments, options)?;
    save_trace(output, &trace)?;
    Ok(trace)
}

fn clear_campaign_reports(output: &Path) -> Result<(), StressforgeError> {
    crate::validate_output_directory(output)?;
    fs::create_dir_all(output)?;
    for name in ["report.json", "report.md", "junit.xml", "summary.txt"] {
        let path = output.join(name);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() || metadata.file_type().is_symlink() => {
                fs::remove_file(path)?;
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    for entry in fs::read_dir(output)? {
        let entry = entry?;
        let path = entry.path();
        let file_type = entry.file_type()?;
        if crate::is_campaign_reproduction(&path) && (file_type.is_file() || file_type.is_symlink())
        {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

pub fn run_external_campaign_file(
    input: &Path,
    output: &Path,
    executable: &OsStr,
    arguments: &[OsString],
    options: ExternalOptions,
) -> Result<CampaignReport, StressforgeError> {
    options.validate()?;
    let campaign: CampaignFile = read_bounded_json(input)?;
    let scenarios = expand_campaign(campaign)?;
    if scenarios
        .iter()
        .any(|scenario| scenario.agent != crate::AgentKind::External)
    {
        return Err(StressforgeError::InvalidCampaign(
            "run campaigns require every scenario agent to be external".to_owned(),
        ));
    }
    clear_campaign_reports(output)?;
    let mut traces = Vec::with_capacity(scenarios.len());
    let mut total_trace_bytes = 0_usize;
    for scenario in scenarios {
        let trace = run_external_scenario(scenario, executable, arguments, options)?;
        let trace_bytes = trace_json(&trace)?.len();
        total_trace_bytes = total_trace_bytes.checked_add(trace_bytes).ok_or_else(|| {
            StressforgeError::InvalidCampaign("campaign trace byte count overflow".to_owned())
        })?;
        if total_trace_bytes > options.max_campaign_trace_bytes {
            return Err(StressforgeError::InvalidCampaign(format!(
                "campaign traces exceed the {}-byte limit",
                options.max_campaign_trace_bytes
            )));
        }
        traces.push(trace);
    }
    write_campaign_traces(traces, output)
}

fn read_bounded_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T, StressforgeError> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_RUN_FILE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_RUN_FILE_BYTES {
        return Err(StressforgeError::InvalidCampaign(format!(
            "run input exceeds {MAX_RUN_FILE_BYTES} bytes"
        )));
    }
    Ok(serde_json::from_slice(&bytes)?)
}
