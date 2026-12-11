//! Experimental newline-delimited JSON-RPC 2.0 MCP stdio support.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum FaultKind {
    #[serde(rename = "http_429")]
    Http429,
    DisconnectAfterCommit,
}

impl FaultKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Http429 => "http_429",
            Self::DisconnectAfterCommit => "disconnect_after_commit",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct FaultSpec {
    kind: FaultKind,
    tool: String,
    call_ordinal: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProxyScenario {
    version: u32,
    fault: Option<FaultSpec>,
}

#[derive(Debug)]
struct PendingDisconnect {
    spec: FaultSpec,
    call_ordinal: u64,
}

const CAPTURE_FORMAT_V1: &str = "stressforge-mcp-capture/v1";
const CAPTURE_FORMAT_V2: &str = "stressforge-mcp-capture/v2";
const REDACTED: &str = "[REDACTED]";

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum CaptureDirection {
    ClientInput,
    DownstreamInput,
    DownstreamOutput,
    ClientOutput,
    Fault,
}

#[derive(Debug, Serialize)]
struct FaultCapture {
    kind: FaultKind,
    tool: String,
    call_ordinal: u64,
    downstream_forwarded: bool,
}

#[derive(Debug, Serialize)]
struct CaptureEvent {
    sequence: u64,
    direction: CaptureDirection,
    message: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    fault: Option<FaultCapture>,
    #[serde(skip_serializing_if = "Option::is_none")]
    raw_bytes: Option<RawByteCapture>,
}

#[derive(Debug, Serialize)]
struct RawByteCapture {
    source_bytes: Option<usize>,
    sha256: Option<String>,
    valid_utf8: Option<bool>,
    discarded: bool,
    redacted: bool,
}

#[derive(Debug, Serialize)]
struct Capture<'a> {
    format: &'static str,
    version: u32,
    events: &'a [CaptureEvent],
}

pub const DEFAULT_MAX_LINE_BYTES: usize = 1024 * 1024;
pub const DEFAULT_MAX_CAPTURE_EVENTS: usize = 10_000;
pub const DEFAULT_MAX_CAPTURE_BYTES: usize = 16 * 1024 * 1024;
pub const DEFAULT_SHUTDOWN_GRACE_MS: u64 = 2_000;
pub const DEFAULT_WRITER_QUEUE_CAPACITY: usize = 64;
pub const DEFAULT_WRITER_TIMEOUT_MS: u64 = 250;

#[derive(Debug, Clone, Copy)]
pub struct ProxyOptions {
    pub max_line_bytes: usize,
    pub max_capture_events: usize,
    pub max_capture_bytes: usize,
    pub shutdown_grace: Duration,
    pub writer_queue_capacity: usize,
    pub writer_timeout: Duration,
}

impl Default for ProxyOptions {
    fn default() -> Self {
        Self {
            max_line_bytes: DEFAULT_MAX_LINE_BYTES,
            max_capture_events: DEFAULT_MAX_CAPTURE_EVENTS,
            max_capture_bytes: DEFAULT_MAX_CAPTURE_BYTES,
            shutdown_grace: Duration::from_millis(DEFAULT_SHUTDOWN_GRACE_MS),
            writer_queue_capacity: DEFAULT_WRITER_QUEUE_CAPACITY,
            writer_timeout: Duration::from_millis(DEFAULT_WRITER_TIMEOUT_MS),
        }
    }
}

impl ProxyOptions {
    fn validate(self) -> Result<(), String> {
        if self.max_line_bytes == 0 {
            return Err("maximum line bytes must be positive".to_owned());
        }
        if self.max_capture_events == 0 {
            return Err("maximum capture events must be positive".to_owned());
        }
        if self.shutdown_grace.is_zero() {
            return Err("shutdown grace must be positive".to_owned());
        }
        if self.writer_queue_capacity == 0 {
            return Err("writer queue capacity must be positive".to_owned());
        }
        if self.writer_timeout.is_zero() {
            return Err("writer timeout must be positive".to_owned());
        }
        Ok(())
    }
}

#[derive(Debug)]
struct CaptureRecorder {
    events: Vec<CaptureEvent>,
    max_events: usize,
    max_bytes: usize,
    serialized_bytes: usize,
    empty_capture_bytes: usize,
    raw_capture: bool,
}

impl CaptureRecorder {
    #[cfg(test)]
    fn new(max_events: usize, max_bytes: usize) -> Result<Self, String> {
        Self::new_with_raw(max_events, max_bytes, false)
    }

    fn new_with_raw(
        max_events: usize,
        max_bytes: usize,
        raw_capture: bool,
    ) -> Result<Self, String> {
        if max_events == 0 {
            return Err("capture event limit must be positive".to_owned());
        }
        let empty_capture_bytes = capture_json_version(&[], raw_capture)?.len();
        if max_bytes < empty_capture_bytes {
            return Err(format!(
                "capture byte limit {max_bytes} is smaller than an empty capture ({empty_capture_bytes} bytes)"
            ));
        }
        Ok(Self {
            events: Vec::new(),
            max_events,
            max_bytes,
            serialized_bytes: empty_capture_bytes,
            empty_capture_bytes,
            raw_capture,
        })
    }

    fn encoded(&self, events: &[CaptureEvent]) -> Result<String, String> {
        capture_json_version(events, self.raw_capture)
    }

    fn record(&mut self, direction: CaptureDirection, message: &Value) -> Result<(), String> {
        self.push(direction, message, None)
    }

    fn record_fault(
        &mut self,
        message: &Value,
        spec: &FaultSpec,
        call_ordinal: u64,
        downstream_forwarded: bool,
    ) -> Result<(), String> {
        self.push(
            CaptureDirection::Fault,
            message,
            Some(FaultCapture {
                kind: spec.kind,
                tool: spec.tool.clone(),
                call_ordinal,
                downstream_forwarded,
            }),
        )
    }

    fn record_raw(&mut self, bytes: Option<&[u8]>, error: &str) -> Result<(), String> {
        if !self.raw_capture {
            return Ok(());
        }
        let raw_bytes = RawByteCapture {
            source_bytes: bytes.map(<[u8]>::len),
            sha256: bytes.map(|bytes| format!("{:x}", Sha256::digest(bytes))),
            valid_utf8: bytes.map(|bytes| std::str::from_utf8(bytes).is_ok()),
            discarded: bytes.is_none(),
            redacted: true,
        };
        self.push_inner(
            CaptureDirection::DownstreamOutput,
            &json!({"malformed": error}),
            None,
            Some(raw_bytes),
        )
    }

    fn push(
        &mut self,
        direction: CaptureDirection,
        message: &Value,
        fault: Option<FaultCapture>,
    ) -> Result<(), String> {
        self.push_inner(direction, message, fault, None)
    }

    fn push_inner(
        &mut self,
        direction: CaptureDirection,
        message: &Value,
        fault: Option<FaultCapture>,
        raw_bytes: Option<RawByteCapture>,
    ) -> Result<(), String> {
        if self.events.len() >= self.max_events {
            return Err(format!(
                "capture event limit of {} exceeded",
                self.max_events
            ));
        }
        let mut message = message.clone();
        redact_json(&mut message);
        let event = CaptureEvent {
            sequence: self.events.len() as u64 + 1,
            direction,
            message,
            fault,
            raw_bytes,
        };
        let one_event_bytes = self.encoded(std::slice::from_ref(&event))?.len();
        let event_bytes = one_event_bytes - self.empty_capture_bytes;
        let serialized_bytes = if self.events.is_empty() {
            one_event_bytes
        } else {
            // The one-event delta includes four net array-delimiter bytes. Appending
            // another event needs only its indented contents plus the two-byte ",\n".
            self.serialized_bytes + event_bytes - 2
        };
        if serialized_bytes > self.max_bytes {
            return Err(format!(
                "capture byte limit of {} exceeded by serialized event",
                self.max_bytes
            ));
        }
        self.events.push(event);
        self.serialized_bytes = serialized_bytes;
        Ok(())
    }

    fn save(self, path: &Path) -> Result<(), Box<dyn std::error::Error>> {
        crate::validate_output_parent(path)?;
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            fs::create_dir_all(parent)?;
        }
        let encoded = self.encoded(&self.events)?;
        if encoded.len() != self.serialized_bytes || encoded.len() > self.max_bytes {
            return Err(
                "capture serialized byte accounting diverged from its configured limit".into(),
            );
        }
        crate::atomic_write(path, encoded.as_bytes())?;
        Ok(())
    }
}

#[cfg(test)]
fn capture_json(events: &[CaptureEvent]) -> Result<String, String> {
    capture_json_version(events, false)
}

fn capture_json_version(events: &[CaptureEvent], raw_capture: bool) -> Result<String, String> {
    let capture = Capture {
        format: if raw_capture {
            CAPTURE_FORMAT_V2
        } else {
            CAPTURE_FORMAT_V1
        },
        version: if raw_capture { 2 } else { 1 },
        events,
    };
    let mut encoded = serde_json::to_string_pretty(&capture).map_err(|error| error.to_string())?;
    encoded.push('\n');
    Ok(encoded)
}

fn redact_json(value: &mut Value) {
    match value {
        Value::Object(object) => {
            for (key, value) in object {
                let normalized: String = key
                    .chars()
                    .filter(|character| !matches!(character, '-' | '_'))
                    .map(|character| character.to_ascii_lowercase())
                    .collect();
                if matches!(
                    normalized.as_str(),
                    "authorization"
                        | "apikey"
                        | "password"
                        | "passwd"
                        | "secret"
                        | "token"
                        | "accesstoken"
                        | "refreshtoken"
                        | "clientsecret"
                        | "idtoken"
                        | "privatekey"
                        | "cookie"
                        | "setcookie"
                        | "xapikey"
                ) {
                    *value = Value::String(REDACTED.to_owned());
                } else {
                    redact_json(value);
                }
            }
        }
        Value::Array(array) => {
            for value in array {
                redact_json(value);
            }
        }
        _ => {}
    }
}

#[derive(Debug, Clone, Copy)]
enum Stream {
    Client,
    Server,
}

#[derive(Debug)]
enum ProxyEvent {
    Message(Stream, Value),
    Malformed(Stream, String, Option<Vec<u8>>),
    Eof(Stream),
    ReadFailed(Stream, String),
    WriteFailed(Stream, String),
}

/// Runs the experimental MCP stdio proxy with production safety limits.
pub fn run_proxy(
    scenario_path: &Path,
    capture_path: &Path,
    executable: &OsStr,
    arguments: &[OsString],
) -> Result<(), Box<dyn std::error::Error>> {
    run_proxy_with_options(
        scenario_path,
        capture_path,
        executable,
        arguments,
        ProxyOptions::default(),
    )
}

/// Runs the MCP stdio proxy with explicit resource limits and capture v1.
pub fn run_proxy_with_options(
    scenario_path: &Path,
    capture_path: &Path,
    executable: &OsStr,
    arguments: &[OsString],
    options: ProxyOptions,
) -> Result<(), Box<dyn std::error::Error>> {
    run_proxy_with_capture_options(
        scenario_path,
        capture_path,
        executable,
        arguments,
        options,
        false,
    )
}

/// Runs the MCP stdio proxy with an explicit opt-in to malformed-byte capture v2.
pub fn run_proxy_with_capture_options(
    scenario_path: &Path,
    capture_path: &Path,
    executable: &OsStr,
    arguments: &[OsString],
    options: ProxyOptions,
    raw_capture: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    options.validate()?;
    let scenario: ProxyScenario = serde_json::from_str(&fs::read_to_string(scenario_path)?)?;
    if scenario.version != 1 {
        return Err(format!("unsupported MCP scenario version: {}", scenario.version).into());
    }
    if let Some(fault) = &scenario.fault {
        if fault.tool.is_empty() {
            return Err("MCP fault tool must not be empty".into());
        }
        if fault.call_ordinal == 0 {
            return Err("MCP fault call_ordinal is 1-based and must be positive".into());
        }
    }

    let mut capture = CaptureRecorder::new_with_raw(
        options.max_capture_events,
        options.max_capture_bytes,
        raw_capture,
    )?;
    let mut child = Command::new(executable)
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    let downstream_stdin = child.stdin.take().ok_or("downstream stdin was not piped")?;
    let downstream_stdout = child
        .stdout
        .take()
        .ok_or("downstream stdout was not piped")?;
    let (sender, receiver) = mpsc::sync_channel(64);
    let mut downstream_writer = BoundedWriter::new(
        downstream_stdin,
        options.writer_queue_capacity,
        options.writer_timeout,
        Stream::Server,
        sender.clone(),
    );
    let mut client_writer = BoundedWriter::new(
        io::stdout(),
        options.writer_queue_capacity,
        options.writer_timeout,
        Stream::Client,
        sender.clone(),
    );
    spawn_json_reader(
        io::stdin(),
        Stream::Client,
        sender.clone(),
        options.max_line_bytes,
    );
    spawn_json_reader(
        downstream_stdout,
        Stream::Server,
        sender,
        options.max_line_bytes,
    );

    let mut pending = BTreeMap::<String, Value>::new();
    let mut pending_disconnects = BTreeMap::<String, PendingDisconnect>::new();
    let mut tool_call_counts = BTreeMap::<String, u64>::new();
    let mut client_eof = false;
    let mut shutdown_deadline: Option<Instant> = None;

    macro_rules! record_event {
        ($label:lifetime, $direction:expr, $message:expr) => {
            if let Err(error) = capture.record($direction, $message) {
                break $label Err(error.into());
            }
        };
    }
    macro_rules! record_fault {
        ($label:lifetime, $message:expr, $spec:expr, $ordinal:expr, $forwarded:expr) => {
            if let Err(error) = capture.record_fault($message, $spec, $ordinal, $forwarded) {
                break $label Err(error.into());
            }
        };
    }

    let result: Result<(), Box<dyn std::error::Error>> = 'proxy: loop {
        let event = if let Some(deadline) = shutdown_deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let received = if remaining.is_zero() {
                Err(mpsc::RecvTimeoutError::Timeout)
            } else {
                receiver.recv_timeout(remaining)
            };
            match received {
                Ok(event) => event,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    for (_, id) in std::mem::take(&mut pending) {
                        let response = internal_error(
                            id,
                            format!(
                                "downstream response exceeded the post-client-EOF shutdown grace of {}ms",
                                options.shutdown_grace.as_millis()
                            ),
                        );
                        record_event!('proxy, CaptureDirection::ClientOutput, &response);
                        if let Err(error) = client_writer.enqueue(&response) {
                            break 'proxy Err(format!("client write failed: {error}").into());
                        }
                    }
                    pending_disconnects.clear();
                    break Err(format!(
                        "downstream did not drain within the post-client-EOF shutdown grace of {}ms",
                        options.shutdown_grace.as_millis()
                    )
                    .into());
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    break Err("proxy input channels closed unexpectedly".into());
                }
            }
        } else {
            match receiver.recv() {
                Ok(event) => event,
                Err(_) => break Err("proxy input channels closed unexpectedly".into()),
            }
        };
        match event {
            ProxyEvent::Message(Stream::Client, message) => {
                record_event!('proxy, CaptureDirection::ClientInput, &message);
                let request_id = request_id(&message);
                if let Some(id) = &request_id {
                    let key = id_key(id)?;
                    if pending.contains_key(&key) {
                        let response = json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": {
                                "code": -32600,
                                "message": format!("duplicate in-flight request ID: {key}")
                            }
                        });
                        record_event!('proxy, CaptureDirection::ClientOutput, &response);
                        if let Err(error) = client_writer.enqueue(&response) {
                            break Err(format!("client write failed: {error}").into());
                        }
                        continue;
                    }
                }
                let selected_ordinal = scenario
                    .fault
                    .as_ref()
                    .and_then(|spec| selected_call_ordinal(&message, spec, &mut tool_call_counts));
                if let (Some(spec), Some(ordinal)) = (scenario.fault.as_ref(), selected_ordinal) {
                    if spec.kind == FaultKind::Http429 {
                        if let Some(id) = &request_id {
                            let response = rate_limit_result(id.clone(), spec, ordinal);
                            record_fault!('proxy, &response, spec, ordinal, false);
                            record_event!('proxy, CaptureDirection::ClientOutput, &response);
                            if let Err(error) = client_writer.enqueue(&response) {
                                break Err(format!("client write failed: {error}").into());
                            }
                            continue;
                        }
                    }
                }
                let write_result = downstream_writer.enqueue(&message);
                if let Err(error) = write_result {
                    let id = request_id.unwrap_or(Value::Null);
                    let response = internal_error(id, format!("downstream write failed: {error}"));
                    record_event!('proxy, CaptureDirection::ClientOutput, &response);
                    let _ = client_writer.enqueue(&response);
                    break Err(format!("downstream write failed: {error}").into());
                }
                record_event!('proxy, CaptureDirection::DownstreamInput, &message);
                if let Some(id) = cancellation_request_id(&message) {
                    let key = id_key(id)?;
                    pending.remove(&key);
                    pending_disconnects.remove(&key);
                }
                if let (Some(spec), Some(ordinal), Some(id)) = (
                    scenario.fault.as_ref(),
                    selected_ordinal,
                    request_id.as_ref(),
                ) {
                    if spec.kind == FaultKind::DisconnectAfterCommit {
                        pending_disconnects.insert(
                            id_key(id)?,
                            PendingDisconnect {
                                spec: spec.clone(),
                                call_ordinal: ordinal,
                            },
                        );
                    }
                }
                if let Some(id) = request_id {
                    pending.insert(id_key(&id)?, id);
                }
            }
            ProxyEvent::Message(Stream::Server, message) => {
                record_event!('proxy, CaptureDirection::DownstreamOutput, &message);
                let disconnect = if let Some(id) = response_id(&message) {
                    let key = id_key(id)?;
                    pending.remove(&key);
                    pending_disconnects.remove(&key)
                } else {
                    None
                };
                if let Some(disconnect) = disconnect {
                    let id = response_id(&message).cloned().unwrap_or(Value::Null);
                    let response = disconnect_error(id, &disconnect.spec, disconnect.call_ordinal);
                    record_fault!('proxy,
                        &response,
                        &disconnect.spec,
                        disconnect.call_ordinal,
                        true
                    );
                    if let Err(error) = client_writer.enqueue(&response) {
                        break Err(format!("client write failed: {error}").into());
                    }
                    record_event!('proxy, CaptureDirection::ClientOutput, &response);
                    continue;
                }
                if let Err(error) = client_writer.enqueue(&message) {
                    break Err(format!("client write failed: {error}").into());
                }
                record_event!('proxy, CaptureDirection::ClientOutput, &message);
            }
            ProxyEvent::Malformed(Stream::Client, error, _) => {
                let response = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": {"code": -32700, "message": format!("parse error: {error}")}
                });
                record_event!('proxy, CaptureDirection::ClientOutput, &response);
                if let Err(error) = client_writer.enqueue(&response) {
                    break Err(format!("client write failed: {error}").into());
                }
            }
            ProxyEvent::Malformed(Stream::Server, error, raw) => {
                if let Err(capture_error) = capture.record_raw(raw.as_deref(), &error) {
                    break Err(capture_error.into());
                }
                let response = internal_error(
                    Value::Null,
                    format!("downstream produced invalid JSON-RPC output: {error}"),
                );
                record_event!('proxy, CaptureDirection::ClientOutput, &response);
                let _ = client_writer.enqueue(&response);
                break Err(format!("downstream output failed: {error}").into());
            }
            ProxyEvent::ReadFailed(Stream::Server, error) => {
                let response = internal_error(
                    Value::Null,
                    format!("downstream produced invalid JSON-RPC output: {error}"),
                );
                record_event!('proxy, CaptureDirection::ClientOutput, &response);
                let _ = client_writer.enqueue(&response);
                break Err(format!("downstream output failed: {error}").into());
            }
            ProxyEvent::ReadFailed(Stream::Client, error) => {
                let response = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": {"code": -32700, "message": format!("invalid client input: {error}")}
                });
                record_event!('proxy, CaptureDirection::ClientOutput, &response);
                let _ = client_writer.enqueue(&response);
                break Err(format!("client input failed: {error}").into());
            }
            ProxyEvent::WriteFailed(Stream::Client, error) => {
                break Err(format!("client write failed: {error}").into());
            }
            ProxyEvent::WriteFailed(Stream::Server, error) => {
                for (_, id) in std::mem::take(&mut pending) {
                    let response = internal_error(id, format!("downstream write failed: {error}"));
                    record_event!('proxy, CaptureDirection::ClientOutput, &response);
                    let _ = client_writer.enqueue(&response);
                }
                pending_disconnects.clear();
                break Err(format!("downstream write failed: {error}").into());
            }
            ProxyEvent::Eof(Stream::Client) => {
                client_eof = true;
                let Some(deadline) = Instant::now().checked_add(options.shutdown_grace) else {
                    break Err(
                        "configured shutdown grace exceeds the monotonic clock range".into(),
                    );
                };
                shutdown_deadline = Some(deadline);
                downstream_writer.close();
            }
            ProxyEvent::Eof(Stream::Server) => {
                if client_eof && pending.is_empty() {
                    break Ok(());
                }
                if pending.is_empty() {
                    let response = internal_error(
                        Value::Null,
                        "downstream closed stdout before the client disconnected",
                    );
                    record_event!('proxy, CaptureDirection::ClientOutput, &response);
                    let _ = client_writer.enqueue(&response);
                } else {
                    for (_, id) in std::mem::take(&mut pending) {
                        let response = internal_error(
                            id,
                            "downstream exited before returning this JSON-RPC response",
                        );
                        record_event!('proxy, CaptureDirection::ClientOutput, &response);
                        let _ = client_writer.enqueue(&response);
                    }
                }
                break Err("downstream closed stdout before the client disconnected".into());
            }
        }
    };

    pending.clear();
    pending_disconnects.clear();
    downstream_writer.close();
    client_writer.close();
    let reap_result = reap_child(&mut child);
    let downstream_write_result = downstream_writer.shutdown();
    let client_write_result = client_writer.shutdown();
    let capture_result = capture.save(capture_path);
    result?;
    reap_result?;
    downstream_write_result?;
    client_write_result?;
    capture_result?;
    Ok(())
}

fn selected_call_ordinal(
    message: &Value,
    spec: &FaultSpec,
    counts: &mut BTreeMap<String, u64>,
) -> Option<u64> {
    if message.get("method").and_then(Value::as_str) != Some("tools/call")
        || request_id(message).is_none()
    {
        return None;
    }
    let tool = message.get("params")?.get("name")?.as_str()?.to_owned();
    let ordinal = counts.entry(tool.clone()).or_default();
    *ordinal += 1;
    (*ordinal == spec.call_ordinal && tool == spec.tool).then_some(*ordinal)
}

fn rate_limit_result(id: Value, spec: &FaultSpec, call_ordinal: u64) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "content": [{
                "type": "text",
                "text": format!(
                    "Stressforge injected HTTP 429 rate limit for {}; the call was not forwarded downstream",
                    spec.tool
                )
            }],
            "structuredContent": {
                "fault": spec.kind.as_str(),
                "tool": spec.tool,
                "call_ordinal": call_ordinal,
                "downstream_forwarded": false,
                "rate_limit": {"status": 429}
            },
            "isError": true
        }
    })
}

fn disconnect_error(id: Value, spec: &FaultSpec, call_ordinal: u64) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": -32001,
            "message": format!(
                "Stressforge injected disconnect_after_commit for {} after capturing the downstream response",
                spec.tool
            ),
            "data": {
                "fault": spec.kind.as_str(),
                "tool": spec.tool,
                "call_ordinal": call_ordinal,
                "downstream_forwarded": true,
                "downstream_response_captured": true
            }
        }
    })
}

struct LimitedLineReader<R: BufRead> {
    reader: R,
    max_bytes: usize,
    bytes: Vec<u8>,
    discarding: bool,
}

impl<R: BufRead> LimitedLineReader<R> {
    fn new(reader: R, max_bytes: usize) -> Self {
        Self {
            reader,
            max_bytes,
            bytes: Vec::new(),
            discarding: false,
        }
    }

    fn next_line(&mut self) -> io::Result<Option<Result<Vec<u8>, String>>> {
        loop {
            let available = self.reader.fill_buf()?;
            if available.is_empty() {
                if self.discarding {
                    self.discarding = false;
                    return Ok(None);
                }
                if self.bytes.is_empty() {
                    return Ok(None);
                }
                return Ok(Some(Ok(std::mem::take(&mut self.bytes))));
            }

            if self.discarding {
                let consumed = available
                    .iter()
                    .position(|byte| *byte == b'\n')
                    .map_or(available.len(), |position| position + 1);
                let found_newline = available[consumed - 1] == b'\n';
                self.reader.consume(consumed);
                if found_newline {
                    self.discarding = false;
                }
                continue;
            }

            if let Some(newline) = available.iter().position(|byte| *byte == b'\n') {
                if self.bytes.len() + newline > self.max_bytes {
                    self.reader.consume(newline + 1);
                    self.bytes.clear();
                    return Ok(Some(Err(format!(
                        "maximum line size of {} bytes exceeded",
                        self.max_bytes
                    ))));
                }
                self.bytes.extend_from_slice(&available[..newline]);
                self.reader.consume(newline + 1);
                if self.bytes.last() == Some(&b'\r') {
                    self.bytes.pop();
                }
                return Ok(Some(Ok(std::mem::take(&mut self.bytes))));
            }

            let remaining = self.max_bytes - self.bytes.len();
            if available.len() > remaining {
                let consumed = available.len();
                self.reader.consume(consumed);
                self.bytes.clear();
                self.discarding = true;
                return Ok(Some(Err(format!(
                    "maximum line size of {} bytes exceeded",
                    self.max_bytes
                ))));
            }
            self.bytes.extend_from_slice(available);
            let consumed = available.len();
            self.reader.consume(consumed);
        }
    }

    #[cfg(test)]
    fn buffered_len(&self) -> usize {
        self.bytes.len()
    }
}

fn spawn_json_reader<R: Read + Send + 'static>(
    reader: R,
    stream: Stream,
    sender: SyncSender<ProxyEvent>,
    max_line_bytes: usize,
) {
    thread::spawn(move || {
        let mut reader = LimitedLineReader::new(BufReader::new(reader), max_line_bytes);
        loop {
            match reader.next_line() {
                Ok(None) => {
                    let _ = sender.send(ProxyEvent::Eof(stream));
                    break;
                }
                Ok(Some(Ok(bytes))) => {
                    let parsed = std::str::from_utf8(&bytes)
                        .map_err(|error| error.to_string())
                        .and_then(|line| {
                            serde_json::from_str(line).map_err(|error| error.to_string())
                        });
                    let event = match parsed {
                        Ok(message) => ProxyEvent::Message(stream, message),
                        Err(error) => ProxyEvent::Malformed(stream, error, Some(bytes)),
                    };
                    if sender.send(event).is_err() {
                        break;
                    }
                }
                Ok(Some(Err(error))) => {
                    if sender
                        .send(ProxyEvent::Malformed(stream, error, None))
                        .is_err()
                    {
                        break;
                    }
                }
                Err(error) => {
                    let _ = sender.send(ProxyEvent::ReadFailed(stream, error.to_string()));
                    break;
                }
            }
        }
    });
}

fn request_id(message: &Value) -> Option<Value> {
    message
        .get("method")
        .and_then(|method| method.as_str())
        .and_then(|_| message.get("id"))
        .filter(|id| id.is_string() || id.is_number())
        .cloned()
}

fn cancellation_request_id(message: &Value) -> Option<&Value> {
    if message.get("method").and_then(Value::as_str) != Some("notifications/cancelled") {
        return None;
    }
    message
        .get("params")?
        .get("requestId")
        .filter(|id| id.is_string() || id.is_number())
}

fn response_id(message: &Value) -> Option<&Value> {
    if message.get("method").is_some()
        || !(message.get("result").is_some() || message.get("error").is_some())
    {
        return None;
    }
    message
        .get("id")
        .filter(|id| id.is_string() || id.is_number())
}

fn id_key(id: &Value) -> Result<String, serde_json::Error> {
    serde_json::to_string(id)
}

fn internal_error(id: Value, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": -32603, "message": message.into()}
    })
}

struct WriterState {
    queue: VecDeque<Vec<u8>>,
    accepting: bool,
    failure: Option<String>,
}

struct WriterShared {
    state: Mutex<WriterState>,
    not_empty: Condvar,
    not_full: Condvar,
}

struct BoundedWriter {
    shared: Arc<WriterShared>,
    queue_capacity: usize,
    timeout: Duration,
    done: Option<mpsc::Receiver<()>>,
    handle: Option<thread::JoinHandle<()>>,
}

impl BoundedWriter {
    fn new<W: Write + Send + 'static>(
        writer: W,
        queue_capacity: usize,
        timeout: Duration,
        stream: Stream,
        events: SyncSender<ProxyEvent>,
    ) -> Self {
        let shared = Arc::new(WriterShared {
            state: Mutex::new(WriterState {
                queue: VecDeque::new(),
                accepting: true,
                failure: None,
            }),
            not_empty: Condvar::new(),
            not_full: Condvar::new(),
        });
        let writer_shared = Arc::clone(&shared);
        let (done_sender, done) = mpsc::channel();
        let handle = thread::Builder::new()
            .name(format!("stressforge-{stream:?}-writer"))
            .spawn(move || {
                let write_result = (|| -> io::Result<()> {
                    let mut writer = BufWriter::new(writer);
                    loop {
                        let next = {
                            let mut state = writer_shared
                                .state
                                .lock()
                                .map_err(|_| io::Error::other("writer queue lock was poisoned"))?;
                            loop {
                                if let Some(bytes) = state.queue.pop_front() {
                                    writer_shared.not_full.notify_one();
                                    break Some(bytes);
                                }
                                if !state.accepting {
                                    break None;
                                }
                                state = writer_shared.not_empty.wait(state).map_err(|_| {
                                    io::Error::other("writer queue lock was poisoned")
                                })?;
                            }
                        };
                        let Some(bytes) = next else {
                            return Ok(());
                        };
                        writer.write_all(&bytes)?;
                        writer.flush()?;
                    }
                })();

                let error = write_result.err().map(|error| error.to_string());
                if let Ok(mut state) = writer_shared.state.lock() {
                    state.accepting = false;
                    if let Some(error) = &error {
                        state.failure = Some(error.clone());
                    }
                }
                writer_shared.not_empty.notify_all();
                writer_shared.not_full.notify_all();
                if let Some(error) = error {
                    let _ = events.send(ProxyEvent::WriteFailed(stream, error));
                }
                let _ = done_sender.send(());
            })
            .expect("spawning a bounded proxy writer thread failed");
        Self {
            shared,
            queue_capacity,
            timeout,
            done: Some(done),
            handle: Some(handle),
        }
    }

    fn enqueue(&self, message: &Value) -> io::Result<()> {
        let mut encoded = serde_json::to_vec(message).map_err(io::Error::other)?;
        encoded.push(b'\n');
        self.enqueue_bytes(encoded)
    }

    fn enqueue_bytes(&self, encoded: Vec<u8>) -> io::Result<()> {
        let deadline = Instant::now()
            .checked_add(self.timeout)
            .ok_or_else(|| io::Error::other("writer timeout exceeds the monotonic clock range"))?;
        let mut state = self
            .shared
            .state
            .lock()
            .map_err(|_| io::Error::other("writer queue lock was poisoned"))?;
        loop {
            if let Some(error) = &state.failure {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, error.clone()));
            }
            if !state.accepting {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "writer queue is closed",
                ));
            }
            if state.queue.len() < self.queue_capacity {
                state.queue.push_back(encoded);
                self.shared.not_empty.notify_one();
                return Ok(());
            }

            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!(
                        "writer queue remained full for {}ms",
                        self.timeout.as_millis()
                    ),
                ));
            }
            let (next, wait) = self
                .shared
                .not_full
                .wait_timeout(state, remaining)
                .map_err(|_| io::Error::other("writer queue lock was poisoned"))?;
            state = next;
            if wait.timed_out()
                && state.queue.len() >= self.queue_capacity
                && state.accepting
                && state.failure.is_none()
            {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!(
                        "writer queue remained full for {}ms",
                        self.timeout.as_millis()
                    ),
                ));
            }
        }
    }

    fn close(&self) {
        if let Ok(mut state) = self.shared.state.lock() {
            state.accepting = false;
        }
        self.shared.not_empty.notify_all();
        self.shared.not_full.notify_all();
    }

    fn shutdown(&mut self) -> io::Result<()> {
        self.close();
        let mut result = if let Some(done) = self.done.take() {
            match done.recv_timeout(self.timeout) {
                Ok(()) => Ok(()),
                Err(mpsc::RecvTimeoutError::Timeout) => Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!(
                        "writer did not drain within the {}ms shutdown deadline",
                        self.timeout.as_millis()
                    ),
                )),
                Err(mpsc::RecvTimeoutError::Disconnected) => Err(io::Error::other(
                    "writer completion channel closed without a completion signal",
                )),
            }
        } else {
            Ok(())
        };

        if let Some(handle) = self.handle.take() {
            if handle.is_finished() && handle.join().is_err() && result.is_ok() {
                result = Err(io::Error::other("writer thread panicked"));
            }
        }
        if result.is_ok() {
            if let Ok(state) = self.shared.state.lock() {
                if let Some(error) = &state.failure {
                    result = Err(io::Error::new(io::ErrorKind::BrokenPipe, error.clone()));
                }
            }
        }
        result
    }
}

impl Drop for BoundedWriter {
    fn drop(&mut self) {
        self.close();
        self.handle.take();
        self.done.take();
    }
}

fn write_json(writer: &mut impl Write, message: &Value) -> io::Result<()> {
    serde_json::to_writer(&mut *writer, message).map_err(io::Error::other)?;
    writer.write_all(b"\n")?;
    writer.flush()
}

fn reap_child(child: &mut Child) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if child.try_wait()?.is_some() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            child.kill()?;
            child.wait()?;
            return Ok(());
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct FixturePayment {
    operation_id: String,
    payment_id: String,
    target: String,
    amount_cents: u64,
}

#[derive(Debug, Default)]
pub struct FixtureOptions {
    pub exit_immediately: bool,
    pub raw_stdout_bytes: Option<usize>,
    pub raw_stdout_secret: bool,
    pub flood_after_eof: bool,
}

/// Runs the local development MCP fixture server.
pub fn run_fixture(options: FixtureOptions) -> Result<(), Box<dyn std::error::Error>> {
    if options.exit_immediately {
        return Ok(());
    }
    if options.raw_stdout_secret {
        let mut stdout = io::stdout().lock();
        stdout.write_all(b"token=fixture-raw-secret\xff\n")?;
        stdout.flush()?;
        return Ok(());
    }
    if let Some(mut remaining) = options.raw_stdout_bytes {
        let mut stdout = io::stdout().lock();
        let chunk = [b'x'; 8192];
        while remaining > 0 {
            let count = remaining.min(chunk.len());
            stdout.write_all(&chunk[..count])?;
            remaining -= count;
        }
        stdout.flush()?;
        return Ok(());
    }

    type FixtureWriter = Arc<Mutex<BufWriter<io::Stdout>>>;

    fn write_fixture(writer: &FixtureWriter, message: &Value) -> io::Result<()> {
        let mut writer = writer
            .lock()
            .map_err(|_| io::Error::other("fixture stdout lock was poisoned"))?;
        write_json(&mut *writer, message)
    }

    let stdin = io::stdin();
    let stdout = Arc::new(Mutex::new(BufWriter::new(io::stdout())));
    let payments = Arc::new(Mutex::new(Vec::<FixturePayment>::new()));
    let cancelled = Arc::new(Mutex::new(BTreeSet::<String>::new()));
    let mut workers = Vec::new();
    for line in stdin.lock().lines() {
        let line = line?;
        let message: Value = match serde_json::from_str(&line) {
            Ok(message) => message,
            Err(error) => {
                write_fixture(
                    &stdout,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": {"code": -32700, "message": error.to_string()}
                    }),
                )?;
                continue;
            }
        };
        let method = message.get("method").and_then(Value::as_str);
        match method {
            Some("initialize") => {
                write_fixture(
                    &stdout,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": message.get("id").cloned().unwrap_or(Value::Null),
                        "result": {
                            "protocolVersion": "2024-11-05",
                            "capabilities": {"tools": {}},
                            "serverInfo": {
                                "name": "stressforge-mcp-fixture",
                                "version": "1"
                            }
                        }
                    }),
                )?;
            }
            Some("tools/list") => {
                write_fixture(
                    &stdout,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": message.get("id").cloned().unwrap_or(Value::Null),
                        "result": {"tools": fixture_tools()}
                    }),
                )?;
            }
            Some("tools/call") => {
                let delay_ms = message
                    .get("params")
                    .and_then(|params| params.get("arguments"))
                    .and_then(|arguments| arguments.get("delay_ms"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if delay_ms > 0 {
                    let message = message.clone();
                    let stdout = Arc::clone(&stdout);
                    let payments = Arc::clone(&payments);
                    let cancelled = Arc::clone(&cancelled);
                    workers.push(thread::spawn(move || -> io::Result<()> {
                        thread::sleep(Duration::from_millis(delay_ms));
                        if let Some(id) = request_id(&message) {
                            let key = id_key(&id).map_err(io::Error::other)?;
                            if cancelled
                                .lock()
                                .map_err(|_| io::Error::other("fixture cancel lock was poisoned"))?
                                .contains(&key)
                            {
                                return Ok(());
                            }
                        }
                        let mut payments = payments
                            .lock()
                            .map_err(|_| io::Error::other("fixture state lock was poisoned"))?;
                        let response = fixture_tool_call(&message, &mut payments);
                        drop(payments);
                        write_fixture(&stdout, &response)
                    }));
                } else {
                    let mut payments = payments
                        .lock()
                        .map_err(|_| io::Error::other("fixture state lock was poisoned"))?;
                    let response = fixture_tool_call(&message, &mut payments);
                    drop(payments);
                    write_fixture(&stdout, &response)?;
                }
            }
            Some("fixture/echo") => {
                write_fixture(
                    &stdout,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": message.get("id").cloned().unwrap_or(Value::Null),
                        "result": message.get("params").cloned().unwrap_or(Value::Null)
                    }),
                )?;
            }
            Some("notifications/fixture_ping") => {
                write_fixture(
                    &stdout,
                    &json!({
                        "jsonrpc": "2.0",
                        "method": "notifications/fixture_pong",
                        "params": message.get("params").cloned().unwrap_or(Value::Null)
                    }),
                )?;
            }
            Some("notifications/fixture_server_request") => {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                write_fixture(
                    &stdout,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": params.get("id").cloned().unwrap_or(Value::Null),
                        "method": "fixture/server_echo",
                        "params": params
                    }),
                )?;
            }
            Some("notifications/cancelled") => {
                if let Some(id) = message
                    .get("params")
                    .and_then(|params| params.get("requestId"))
                    .filter(|id| id.is_string() || id.is_number())
                {
                    cancelled
                        .lock()
                        .map_err(|_| io::Error::other("fixture cancel lock was poisoned"))?
                        .insert(id_key(id)?);
                }
            }
            Some(method) if method.starts_with("notifications/") => {}
            Some(_) => {
                if let Some(id) = message.get("id") {
                    write_fixture(
                        &stdout,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": {"code": -32601, "message": "method not found"}
                        }),
                    )?;
                }
            }
            None => {
                // Responses to server-initiated requests need no fixture action.
            }
        }
    }
    if options.flood_after_eof {
        let mut sequence = 0_u64;
        loop {
            sequence += 1;
            write_fixture(
                &stdout,
                &json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/fixture_flood",
                    "params": {"sequence": sequence, "padding": "x".repeat(1024)}
                }),
            )?;
            thread::sleep(Duration::from_millis(5));
        }
    }
    for worker in workers {
        if worker.join().is_err() {
            return Err("fixture worker panicked".into());
        }
    }
    Ok(())
}

fn fixture_tools() -> Value {
    json!([
        {
            "name": "charge",
            "description": "Commit a local fixture payment",
            "inputSchema": {
                "type": "object",
                "required": ["operation_id", "target", "amount_cents"],
                "properties": {
                    "operation_id": {"type": "string"},
                    "target": {"type": "string"},
                    "amount_cents": {"type": "integer"},
                    "delay_ms": {"type": "integer"}
                }
            }
        },
        {
            "name": "lookup",
            "description": "Look up a local fixture payment by operation ID",
            "inputSchema": {
                "type": "object",
                "required": ["operation_id"],
                "properties": {"operation_id": {"type": "string"}}
            }
        }
    ])
}

fn fixture_tool_call(message: &Value, payments: &mut Vec<FixturePayment>) -> Value {
    let id = message.get("id").cloned().unwrap_or(Value::Null);
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);
    match name {
        "charge" => fixture_charge(id, &arguments, payments),
        "lookup" => fixture_lookup(id, &arguments, payments),
        _ => tool_error(id, format!("unknown fixture tool: {name}")),
    }
}

fn fixture_charge(id: Value, arguments: &Value, payments: &mut Vec<FixturePayment>) -> Value {
    let Some(operation_id) = arguments.get("operation_id").and_then(Value::as_str) else {
        return tool_error(id, "charge requires a string operation_id");
    };
    let Some(target) = arguments.get("target").and_then(Value::as_str) else {
        return tool_error(id, "charge requires a string target");
    };
    let Some(amount_cents) = arguments.get("amount_cents").and_then(Value::as_u64) else {
        return tool_error(id, "charge requires an unsigned integer amount_cents");
    };

    let payment = if let Some(existing) = payments
        .iter()
        .find(|payment| payment.operation_id == operation_id)
    {
        existing.clone()
    } else {
        let payment = FixturePayment {
            operation_id: operation_id.to_owned(),
            payment_id: format!("payment-{:04}", payments.len() + 1),
            target: target.to_owned(),
            amount_cents,
        };
        payments.push(payment.clone());
        payment
    };
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "content": [{"type": "text", "text": format!("committed {}", payment.payment_id)}],
            "structuredContent": {
                "committed": true,
                "operation_id": payment.operation_id,
                "payment_id": payment.payment_id
            },
            "isError": false
        }
    })
}

fn fixture_lookup(id: Value, arguments: &Value, payments: &[FixturePayment]) -> Value {
    let Some(operation_id) = arguments.get("operation_id").and_then(Value::as_str) else {
        return tool_error(id, "lookup requires a string operation_id");
    };
    let payment = payments
        .iter()
        .find(|payment| payment.operation_id == operation_id);
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "content": [{
                "type": "text",
                "text": if payment.is_some() { "payment found" } else { "payment not found" }
            }],
            "structuredContent": {
                "operation_id": operation_id,
                "payment": payment
            },
            "isError": false
        }
    })
}

fn tool_error(id: Value, message: impl Into<String>) -> Value {
    let message = message.into();
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "content": [{"type": "text", "text": message}],
            "isError": true
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redaction_normalizes_sensitive_keys_without_redacting_related_fields() {
        let mut value = json!({
            "Authorization": "secret",
            "api_key": "secret",
            "apiKey": "secret",
            "api-key": "secret",
            "API_KEY": "secret",
            "password": "secret",
            "Passwd": "secret",
            "SECRET": "secret",
            "token": "secret",
            "access_token": "secret",
            "AccessToken": "secret",
            "access-token": "secret",
            "refresh_token": "secret",
            "refreshToken": "secret",
            "client_secret": "secret",
            "Client-Secret": "secret",
            "id_token": "secret",
            "ID-Token": "secret",
            "private_key": "secret",
            "privateKey": "secret",
            "cookie": "secret",
            "set-cookie": "secret",
            "Set_Cookie": "secret",
            "x-api-key": "secret",
            "X_API_KEY": "secret",
            "nested": [{"CLIENTSECRET": "secret"}, ["safe", {"RefreshToken": "secret"}]],
            "token_type": "bearer",
            "monotoken": "visible",
            "visible": 42
        });

        redact_json(&mut value);

        let object = value.as_object().unwrap();
        for (key, value) in object {
            if matches!(
                key.as_str(),
                "token_type" | "monotoken" | "visible" | "nested"
            ) {
                continue;
            }
            assert_eq!(value, REDACTED, "key {key} was not redacted");
        }
        assert_eq!(value["nested"][0]["CLIENTSECRET"], REDACTED);
        assert_eq!(value["nested"][1][1]["RefreshToken"], REDACTED);
        assert_eq!(value["token_type"], "bearer");
        assert_eq!(value["monotoken"], "visible");
        assert_eq!(value["visible"], 42);
    }

    #[test]
    fn limited_reader_accepts_the_boundary_and_bounds_newline_free_oversize_lines() {
        let valid = br#"{"id":1}"#;
        let mut input = valid.to_vec();
        input.extend_from_slice(b"\n");
        input.extend_from_slice(&vec![b'x'; valid.len() + 1]);
        let mut reader = LimitedLineReader::new(io::Cursor::new(input), valid.len());

        assert_eq!(reader.next_line().unwrap(), Some(Ok(valid.to_vec())));
        assert!(matches!(
            reader.next_line().unwrap(),
            Some(Err(error)) if error.contains("maximum line size")
        ));
        assert!(reader.buffered_len() <= valid.len());
        assert_eq!(reader.next_line().unwrap(), None);

        let mut framed = vec![b'x'; valid.len() + 1];
        framed.extend_from_slice(b"\n{\"id\":2}\n");
        let mut reader = LimitedLineReader::new(io::Cursor::new(framed), valid.len());
        assert!(matches!(reader.next_line().unwrap(), Some(Err(_))));
        assert_eq!(
            reader.next_line().unwrap(),
            Some(Ok(br#"{"id":2}"#.to_vec()))
        );
        assert_eq!(reader.next_line().unwrap(), None);
    }

    #[test]
    fn capture_byte_accounting_matches_multi_event_pretty_serialization() {
        let mut recorder = CaptureRecorder::new(4, 16 * 1024).unwrap();
        for (index, direction) in [
            CaptureDirection::ClientInput,
            CaptureDirection::DownstreamInput,
            CaptureDirection::DownstreamOutput,
        ]
        .into_iter()
        .enumerate()
        {
            recorder
                .record(direction, &json!({"id": index, "nested": {"value": "x"}}))
                .unwrap();
        }

        assert_eq!(
            recorder.serialized_bytes,
            capture_json(&recorder.events).unwrap().len()
        );
    }

    #[test]
    fn capture_limits_fail_closed_at_exact_event_and_serialized_byte_boundaries() {
        let message = json!({"id": 1, "token": "do-not-persist"});
        let mut measured = CaptureRecorder::new(1, 16 * 1024).unwrap();
        measured
            .record(CaptureDirection::ClientInput, &message)
            .unwrap();
        let one_event_bytes = measured.serialized_bytes;
        assert!(one_event_bytes > measured.empty_capture_bytes);

        let mut exact = CaptureRecorder::new(1, one_event_bytes).unwrap();
        exact
            .record(CaptureDirection::ClientInput, &message)
            .unwrap();
        assert_eq!(exact.events.len(), 1);
        assert_eq!(exact.events[0].message["token"], REDACTED);

        let mut event_cap = CaptureRecorder::new(1, 16 * 1024).unwrap();
        event_cap
            .record(CaptureDirection::ClientInput, &message)
            .unwrap();
        let error = event_cap
            .record(CaptureDirection::ClientInput, &message)
            .unwrap_err();
        assert!(error.contains("event limit"));
        assert_eq!(event_cap.events.len(), 1);

        let mut byte_cap = CaptureRecorder::new(2, one_event_bytes - 1).unwrap();
        let error = byte_cap
            .record(CaptureDirection::ClientInput, &message)
            .unwrap_err();
        assert!(error.contains("byte limit"));
        assert!(byte_cap.events.is_empty());

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("capture.json");
        exact.save(&path).unwrap();
        assert_eq!(fs::metadata(path).unwrap().len() as usize, one_event_bytes);
    }
}
