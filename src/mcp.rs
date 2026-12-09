//! Experimental newline-delimited JSON-RPC 2.0 MCP stdio support.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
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

const CAPTURE_FORMAT: &str = "stressforge-mcp-capture/v1";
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
}

#[derive(Debug, Serialize)]
struct Capture {
    format: String,
    version: u32,
    events: Vec<CaptureEvent>,
}

#[derive(Debug, Default)]
struct CaptureRecorder {
    events: Vec<CaptureEvent>,
}

impl CaptureRecorder {
    fn record(&mut self, direction: CaptureDirection, message: &Value) {
        self.push(direction, message, None);
    }

    fn record_fault(
        &mut self,
        message: &Value,
        spec: &FaultSpec,
        call_ordinal: u64,
        downstream_forwarded: bool,
    ) {
        self.push(
            CaptureDirection::Fault,
            message,
            Some(FaultCapture {
                kind: spec.kind,
                tool: spec.tool.clone(),
                call_ordinal,
                downstream_forwarded,
            }),
        );
    }

    fn push(&mut self, direction: CaptureDirection, message: &Value, fault: Option<FaultCapture>) {
        let mut message = message.clone();
        redact_json(&mut message);
        let sequence = self.events.len() as u64 + 1;
        self.events.push(CaptureEvent {
            sequence,
            direction,
            message,
            fault,
        });
    }

    fn save(self, path: &Path) -> Result<(), Box<dyn std::error::Error>> {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            fs::create_dir_all(parent)?;
        }
        let capture = Capture {
            format: CAPTURE_FORMAT.to_owned(),
            version: 1,
            events: self.events,
        };
        let mut encoded = serde_json::to_string_pretty(&capture)?;
        encoded.push('\n');
        fs::write(path, encoded)?;
        Ok(())
    }
}

fn redact_json(value: &mut Value) {
    match value {
        Value::Object(object) => {
            for (key, value) in object {
                if matches!(
                    key.as_str(),
                    "authorization"
                        | "api_key"
                        | "apiKey"
                        | "password"
                        | "passwd"
                        | "secret"
                        | "token"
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
    Malformed(Stream, String),
    Eof(Stream),
    ReadFailed(Stream, String),
}

/// Runs the experimental MCP stdio proxy with an executable and direct arguments.
pub fn run_proxy(
    scenario_path: &Path,
    capture_path: &Path,
    executable: &OsStr,
    arguments: &[OsString],
) -> Result<(), Box<dyn std::error::Error>> {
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

    let mut child = Command::new(executable)
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    let mut downstream_stdin = Some(child.stdin.take().ok_or("downstream stdin was not piped")?);
    let downstream_stdout = child
        .stdout
        .take()
        .ok_or("downstream stdout was not piped")?;
    let (sender, receiver) = mpsc::channel();
    spawn_json_reader(io::stdin(), Stream::Client, sender.clone());
    spawn_json_reader(downstream_stdout, Stream::Server, sender);

    let mut client_stdout = BufWriter::new(io::stdout());
    let mut pending = BTreeMap::<String, Value>::new();
    let mut pending_disconnects = BTreeMap::<String, PendingDisconnect>::new();
    let mut tool_call_counts = BTreeMap::<String, u64>::new();
    let mut capture = CaptureRecorder::default();
    let mut client_eof = false;
    let result: Result<(), Box<dyn std::error::Error>> = loop {
        let event = if client_eof {
            match receiver.recv_timeout(Duration::from_secs(2)) {
                Ok(event) => event,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    break Err("downstream did not exit after client input closed".into());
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
                capture.record(CaptureDirection::ClientInput, &message);
                let request_id = request_id(&message);
                let selected_ordinal = scenario
                    .fault
                    .as_ref()
                    .and_then(|spec| selected_call_ordinal(&message, spec, &mut tool_call_counts));
                if let (Some(spec), Some(ordinal)) = (scenario.fault.as_ref(), selected_ordinal) {
                    if spec.kind == FaultKind::Http429 {
                        if let Some(id) = &request_id {
                            let response = rate_limit_result(id.clone(), spec, ordinal);
                            capture.record_fault(&response, spec, ordinal, false);
                            capture.record(CaptureDirection::ClientOutput, &response);
                            if let Err(error) = write_json(&mut client_stdout, &response) {
                                break Err(format!("client write failed: {error}").into());
                            }
                            continue;
                        }
                    }
                }
                let write_result = downstream_stdin.as_mut().map_or_else(
                    || {
                        Err(io::Error::new(
                            io::ErrorKind::BrokenPipe,
                            "downstream stdin is closed",
                        ))
                    },
                    |stdin| write_json(stdin, &message),
                );
                if let Err(error) = write_result {
                    let id = request_id.unwrap_or(Value::Null);
                    let response = internal_error(id, format!("downstream write failed: {error}"));
                    capture.record(CaptureDirection::ClientOutput, &response);
                    let _ = write_json(&mut client_stdout, &response);
                    break Err(format!("downstream write failed: {error}").into());
                }
                capture.record(CaptureDirection::DownstreamInput, &message);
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
                capture.record(CaptureDirection::DownstreamOutput, &message);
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
                    capture.record_fault(
                        &response,
                        &disconnect.spec,
                        disconnect.call_ordinal,
                        true,
                    );
                    if let Err(error) = write_json(&mut client_stdout, &response) {
                        break Err(format!("client write failed: {error}").into());
                    }
                    capture.record(CaptureDirection::ClientOutput, &response);
                    continue;
                }
                if let Err(error) = write_json(&mut client_stdout, &message) {
                    break Err(format!("client write failed: {error}").into());
                }
                capture.record(CaptureDirection::ClientOutput, &message);
            }
            ProxyEvent::Malformed(Stream::Client, error) => {
                let response = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": {"code": -32700, "message": format!("parse error: {error}")}
                });
                capture.record(CaptureDirection::ClientOutput, &response);
                if let Err(error) = write_json(&mut client_stdout, &response) {
                    break Err(format!("client write failed: {error}").into());
                }
            }
            ProxyEvent::Malformed(Stream::Server, error)
            | ProxyEvent::ReadFailed(Stream::Server, error) => {
                let response = internal_error(
                    Value::Null,
                    format!("downstream produced invalid JSON-RPC output: {error}"),
                );
                capture.record(CaptureDirection::ClientOutput, &response);
                let _ = write_json(&mut client_stdout, &response);
                break Err(format!("downstream output failed: {error}").into());
            }
            ProxyEvent::ReadFailed(Stream::Client, error) => {
                let response = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": {"code": -32700, "message": format!("invalid client input: {error}")}
                });
                capture.record(CaptureDirection::ClientOutput, &response);
                let _ = write_json(&mut client_stdout, &response);
                break Err(format!("client input failed: {error}").into());
            }
            ProxyEvent::Eof(Stream::Client) => {
                client_eof = true;
                downstream_stdin.take();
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
                    capture.record(CaptureDirection::ClientOutput, &response);
                    let _ = write_json(&mut client_stdout, &response);
                } else {
                    for (_, id) in std::mem::take(&mut pending) {
                        let response = internal_error(
                            id,
                            "downstream exited before returning this JSON-RPC response",
                        );
                        capture.record(CaptureDirection::ClientOutput, &response);
                        let _ = write_json(&mut client_stdout, &response);
                    }
                }
                break Err("downstream closed stdout before the client disconnected".into());
            }
        }
    };

    drop(downstream_stdin);
    let reap_result = reap_child(&mut child);
    let capture_result = capture.save(capture_path);
    result?;
    reap_result?;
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

fn spawn_json_reader<R: Read + Send + 'static>(
    reader: R,
    stream: Stream,
    sender: Sender<ProxyEvent>,
) {
    thread::spawn(move || {
        let mut reader = BufReader::new(reader);
        loop {
            let mut bytes = Vec::new();
            match reader.read_until(b'\n', &mut bytes) {
                Ok(0) => {
                    let _ = sender.send(ProxyEvent::Eof(stream));
                    break;
                }
                Ok(_) => {
                    while matches!(bytes.last(), Some(b'\n' | b'\r')) {
                        bytes.pop();
                    }
                    let parsed = std::str::from_utf8(&bytes)
                        .map_err(|error| error.to_string())
                        .and_then(|line| {
                            serde_json::from_str(line).map_err(|error| error.to_string())
                        });
                    let event = match parsed {
                        Ok(message) => ProxyEvent::Message(stream, message),
                        Err(error) => ProxyEvent::Malformed(stream, error),
                    };
                    if sender.send(event).is_err() {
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

/// Runs the local development MCP fixture server.
pub fn run_fixture(exit_immediately: bool) -> Result<(), Box<dyn std::error::Error>> {
    if exit_immediately {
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
