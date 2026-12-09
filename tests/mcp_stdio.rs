use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};
use tempfile::TempDir;

const TIMEOUT: Duration = Duration::from_secs(3);

struct McpClient {
    _directory: TempDir,
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<std::io::Result<Option<String>>>,
    capture_path: PathBuf,
}

impl McpClient {
    fn spawn(scenario: Value) -> Self {
        Self::spawn_with_args(scenario, &[])
    }

    fn spawn_with_args(scenario: Value, downstream_args: &[&str]) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let scenario_path = directory.path().join("scenario.json");
        let capture_path = directory.path().join("capture.json");
        fs::write(&scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();
        Self::spawn_at(&scenario_path, &capture_path, directory, downstream_args)
    }

    fn spawn_at(
        scenario_path: &Path,
        capture_path: &Path,
        directory: TempDir,
        downstream_args: &[&str],
    ) -> Self {
        let binary = env!("CARGO_BIN_EXE_stressforge");
        let mut child = Command::new(binary)
            .arg("mcp-proxy")
            .arg("--scenario")
            .arg(scenario_path)
            .arg("--capture")
            .arg(capture_path)
            .arg("--")
            .arg(binary)
            .arg("mcp-fixture")
            .args(downstream_args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (sender, lines) = mpsc::channel();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) => {
                        let _ = sender.send(Ok(None));
                        break;
                    }
                    Ok(_) => {
                        if sender.send(Ok(Some(line))).is_err() {
                            break;
                        }
                    }
                    Err(error) => {
                        let _ = sender.send(Err(error));
                        break;
                    }
                }
            }
        });
        Self {
            _directory: directory,
            child,
            stdin: Some(stdin),
            lines,
            capture_path: capture_path.to_path_buf(),
        }
    }

    fn send(&mut self, message: &Value) {
        let encoded = serde_json::to_string(message).unwrap();
        self.write_raw(&encoded);
    }

    fn write_raw(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{line}").unwrap();
        stdin.flush().unwrap();
    }

    fn write_bytes(&mut self, bytes: &[u8]) {
        let stdin = self.stdin.as_mut().unwrap();
        stdin.write_all(bytes).unwrap();
        stdin.flush().unwrap();
    }

    fn read(&self) -> Value {
        match self.lines.recv_timeout(TIMEOUT) {
            Ok(Ok(Some(line))) => serde_json::from_str(&line).unwrap(),
            Ok(Ok(None)) => panic!("proxy stdout closed before a response arrived"),
            Ok(Err(error)) => panic!("proxy stdout read failed: {error}"),
            Err(error) => panic!("timed out waiting for proxy output: {error}"),
        }
    }

    fn try_read(&self, timeout: Duration) -> Option<Value> {
        match self.lines.recv_timeout(timeout) {
            Ok(Ok(Some(line))) => Some(serde_json::from_str(&line).unwrap()),
            Ok(Ok(None)) => panic!("proxy stdout closed unexpectedly"),
            Ok(Err(error)) => panic!("proxy stdout read failed: {error}"),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(error) => panic!("proxy output channel failed: {error}"),
        }
    }

    fn request(&mut self, id: Value, method: &str, params: Value) -> Value {
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id.clone(),
            "method": method,
            "params": params,
        }));
        loop {
            let response = self.read();
            if response.get("id") == Some(&id) {
                return response;
            }
        }
    }

    fn capture(&self) -> Value {
        serde_json::from_str(&fs::read_to_string(&self.capture_path).unwrap()).unwrap()
    }

    fn close(&mut self) -> std::process::ExitStatus {
        self.stdin.take();
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            if Instant::now() >= deadline {
                self.child.kill().unwrap();
                self.child.wait().unwrap();
                panic!("proxy did not exit after client stdin closed");
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        self.stdin.take();
        if self.child.try_wait().unwrap().is_none() {
            self.child.kill().unwrap();
        }
        self.child.wait().unwrap();
    }
}

fn initialize(client: &mut McpClient) {
    let response = client.request(
        json!(1),
        "initialize",
        json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": {"name": "integration-client", "version": "1"}
        }),
    );
    assert_eq!(response["id"], 1);
    assert_eq!(
        response["result"]["serverInfo"]["name"],
        "stressforge-mcp-fixture"
    );
}

fn charge(id: Value, operation_id: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": {
            "name": "charge",
            "arguments": {
                "operation_id": operation_id,
                "target": "order-mcp",
                "amount_cents": 1250
            }
        }
    })
}

#[test]
fn real_proxy_preserves_baseline_mcp_requests_ids_and_notifications() {
    let mut client = McpClient::spawn(json!({"version": 1}));
    initialize(&mut client);
    client.send(&json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    }));

    let tools = client.request(json!("tools-A"), "tools/list", json!({}));
    assert_eq!(tools["id"], "tools-A");
    let names: Vec<_> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"charge"));
    assert!(names.contains(&"lookup"));
    client.close();
    let capture = client.capture();
    assert!(capture["events"].as_array().unwrap().iter().any(|event| {
        event["direction"] == "downstream_input"
            && event["message"]["method"] == "notifications/initialized"
    }));
}

#[test]
fn real_proxy_passes_tool_calls_and_lookup_without_rewriting_ids() {
    let mut client = McpClient::spawn(json!({"version": 1}));
    initialize(&mut client);

    client.send(&charge(json!(42), "op-baseline"));
    let charged = client.read();
    assert_eq!(charged["id"], 42);
    assert_eq!(charged["result"]["isError"], false);
    assert_eq!(
        charged["result"]["structuredContent"]["operation_id"],
        "op-baseline"
    );

    let lookup = client.request(
        json!("lookup-baseline"),
        "tools/call",
        json!({
            "name": "lookup",
            "arguments": {"operation_id": "op-baseline"}
        }),
    );
    assert_eq!(lookup["id"], "lookup-baseline");
    assert_eq!(
        lookup["result"]["structuredContent"]["payment"]["operation_id"],
        "op-baseline"
    );

    client.send(&json!({
        "jsonrpc": "2.0",
        "method": "notifications/fixture_ping",
        "params": {"value": "unchanged"}
    }));
    let notification = client.read();
    assert_eq!(notification["method"], "notifications/fixture_pong");
    assert_eq!(notification["params"]["value"], "unchanged");

    let echo = client.request(
        json!("echo-1"),
        "fixture/echo",
        json!({"nested": [1, true, {"value": "unchanged"}]}),
    );
    assert_eq!(
        echo["result"],
        json!({"nested": [1, true, {"value": "unchanged"}]})
    );
    client.close();
}

#[test]
fn real_proxy_correlates_out_of_order_responses_by_request_id() {
    let mut client = McpClient::spawn(json!({"version": 1}));
    initialize(&mut client);

    let mut delayed = charge(json!("slow-call"), "op-slow");
    delayed["params"]["arguments"]["delay_ms"] = json!(80);
    client.send(&delayed);
    client.send(&json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": "tools/call",
        "params": {"name": "lookup", "arguments": {"operation_id": "op-missing"}}
    }));

    let first = client.read();
    assert_eq!(
        first["id"], 7,
        "the fast lookup must overtake the delayed call"
    );
    assert_eq!(first["result"]["structuredContent"]["payment"], Value::Null);
    let second = client.read();
    assert_eq!(second["id"], "slow-call");
    assert_eq!(
        second["result"]["structuredContent"]["operation_id"],
        "op-slow"
    );
    client.close();
}

#[test]
fn real_proxy_forwards_cancellation_while_a_call_is_in_flight() {
    let mut client = McpClient::spawn(json!({"version": 1}));
    initialize(&mut client);

    let mut delayed = charge(json!("cancel-me"), "op-cancelled");
    delayed["params"]["arguments"]["delay_ms"] = json!(100);
    client.send(&delayed);
    client.send(&json!({
        "jsonrpc": "2.0",
        "method": "notifications/cancelled",
        "params": {"requestId": "cancel-me", "reason": "integration test cancellation"}
    }));
    client.send(&json!({
        "jsonrpc": "2.0",
        "id": 8,
        "method": "tools/call",
        "params": {"name": "lookup", "arguments": {"operation_id": "op-cancelled"}}
    }));

    let lookup = client.read();
    assert_eq!(lookup["id"], 8, "lookup must pass the in-flight charge");
    assert_eq!(
        lookup["result"]["structuredContent"]["payment"],
        Value::Null
    );
    assert!(
        client.try_read(Duration::from_millis(200)).is_none(),
        "a cancelled request must not emit a late response"
    );

    let confirmed = client.request(
        json!(9),
        "tools/call",
        json!({"name": "lookup", "arguments": {"operation_id": "op-cancelled"}}),
    );
    assert_eq!(
        confirmed["result"]["structuredContent"]["payment"],
        Value::Null
    );
    let status = client.close();
    assert!(status.success(), "cancelled session must shut down cleanly");
    let capture = client.capture();
    assert!(!capture["events"].as_array().unwrap().iter().any(|event| {
        event["direction"] == "client_output" && event["message"]["id"] == "cancel-me"
    }));
}

#[test]
fn real_capture_is_ordered_versioned_and_recursively_redacted() {
    let mut client = McpClient::spawn(json!({"version": 1}));
    let sensitive = json!({
        "authorization": "fixture-authorization-value",
        "api_key": "fixture-api-key-value",
        "apiKey": "fixture-apiKey-value",
        "password": "fixture-password-value",
        "passwd": "fixture-passwd-value",
        "secret": "fixture-secret-value",
        "token": "fixture-token-value",
        "nested": [{
            "authorization": "fixture-nested-authorization-value",
            "safe": {"token": "fixture-nested-token-value", "visible": 42}
        }],
        "visible": "unchanged"
    });
    let response = client.request(json!("redact-1"), "fixture/echo", sensitive.clone());
    assert_eq!(
        response["result"], sensitive,
        "proxy payload stays unredacted"
    );
    client.close();

    let capture = client.capture();
    assert_eq!(capture["format"], "stressforge-mcp-capture/v1");
    assert_eq!(capture["version"], 1);
    assert!(capture.get("timestamp").is_none());
    let events = capture["events"].as_array().unwrap();
    assert_eq!(events.len(), 4);
    assert_eq!(
        events
            .iter()
            .map(|event| event["sequence"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [1, 2, 3, 4]
    );
    assert_eq!(
        events
            .iter()
            .map(|event| event["direction"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "client_input",
            "downstream_input",
            "downstream_output",
            "client_output"
        ]
    );
    for event in events {
        assert!(event.get("timestamp").is_none());
        let encoded = serde_json::to_string(event).unwrap();
        for value in [
            "fixture-authorization-value",
            "fixture-api-key-value",
            "fixture-apiKey-value",
            "fixture-password-value",
            "fixture-passwd-value",
            "fixture-secret-value",
            "fixture-token-value",
            "fixture-nested-authorization-value",
            "fixture-nested-token-value",
        ] {
            assert!(
                !encoded.contains(value),
                "unredacted capture value: {value}"
            );
        }
    }
    let captured = &events[0]["message"]["params"];
    for key in [
        "authorization",
        "api_key",
        "apiKey",
        "password",
        "passwd",
        "secret",
        "token",
    ] {
        assert_eq!(captured[key], "[REDACTED]");
    }
    assert_eq!(captured["nested"][0]["authorization"], "[REDACTED]");
    assert_eq!(captured["nested"][0]["safe"]["token"], "[REDACTED]");
    assert_eq!(captured["nested"][0]["safe"]["visible"], 42);
    assert_eq!(captured["visible"], "unchanged");
}

#[test]
fn http_429_returns_tool_error_without_reaching_or_committing_downstream() {
    let mut client = McpClient::spawn(json!({
        "version": 1,
        "fault": {"kind": "http_429", "tool": "charge", "call_ordinal": 1}
    }));
    initialize(&mut client);

    client.send(&charge(json!("rate-limited"), "op-rate-limited"));
    let response = client.read();
    assert_eq!(response["id"], "rate-limited");
    assert_eq!(response["result"]["isError"], true);
    assert_eq!(response["result"]["structuredContent"]["fault"], "http_429");
    assert_eq!(
        response["result"]["structuredContent"]["downstream_forwarded"],
        false
    );
    assert!(response["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("429"));

    let lookup = client.request(
        json!(10),
        "tools/call",
        json!({"name": "lookup", "arguments": {"operation_id": "op-rate-limited"}}),
    );
    assert_eq!(
        lookup["result"]["structuredContent"]["payment"],
        Value::Null
    );
    client.close();

    let capture = client.capture();
    let events = capture["events"].as_array().unwrap();
    assert!(!events.iter().any(|event| {
        event["direction"] == "downstream_input"
            && event["message"]["method"] == "tools/call"
            && event["message"]["params"]["name"] == "charge"
    }));
    let fault_index = events
        .iter()
        .position(|event| event["direction"] == "fault")
        .unwrap();
    let fault = &events[fault_index];
    assert_eq!(fault["fault"]["kind"], "http_429");
    assert_eq!(fault["fault"]["tool"], "charge");
    assert_eq!(fault["fault"]["call_ordinal"], 1);
    assert_eq!(fault["fault"]["downstream_forwarded"], false);
    assert_eq!(fault["message"]["id"], "rate-limited");
    let client_input = events
        .iter()
        .position(|event| {
            event["direction"] == "client_input" && event["message"]["id"] == "rate-limited"
        })
        .unwrap();
    let client_output = events
        .iter()
        .position(|event| {
            event["direction"] == "client_output" && event["message"]["id"] == "rate-limited"
        })
        .unwrap();
    assert!(client_input < fault_index && fault_index < client_output);
}

#[test]
fn disconnect_after_commit_preserves_real_response_and_lookup_reconciles() {
    let mut client = McpClient::spawn(json!({
        "version": 1,
        "fault": {"kind": "disconnect_after_commit", "tool": "charge", "call_ordinal": 1}
    }));
    initialize(&mut client);

    client.send(&charge(json!("disconnect-1"), "op-original"));
    let response = client.read();
    assert_eq!(response["id"], "disconnect-1");
    assert!(response.get("result").is_none());
    assert_eq!(response["error"]["code"], -32001);
    assert_eq!(
        response["error"]["data"]["fault"],
        "disconnect_after_commit"
    );
    assert_eq!(
        response["error"]["data"]["downstream_response_captured"],
        true
    );
    assert!(response["error"]["message"]
        .as_str()
        .unwrap()
        .contains("disconnect_after_commit"));

    let lookup = client.request(
        json!("reconcile-1"),
        "tools/call",
        json!({"name": "lookup", "arguments": {"operation_id": "op-original"}}),
    );
    let payment = &lookup["result"]["structuredContent"]["payment"];
    assert_eq!(payment["operation_id"], "op-original");
    assert_eq!(payment["payment_id"], "payment-0001");
    client.close();

    let capture = client.capture();
    let events = capture["events"].as_array().unwrap();
    let downstream_response = events
        .iter()
        .position(|event| {
            event["direction"] == "downstream_output" && event["message"]["id"] == "disconnect-1"
        })
        .unwrap();
    assert_eq!(
        events[downstream_response]["message"]["result"]["structuredContent"]["committed"],
        true
    );
    let fault_index = events
        .iter()
        .position(|event| event["direction"] == "fault")
        .unwrap();
    assert_eq!(events[fault_index]["fault"]["downstream_forwarded"], true);
    assert_eq!(events[fault_index]["message"]["id"], "disconnect-1");
    let client_response = events
        .iter()
        .position(|event| {
            event["direction"] == "client_output" && event["message"]["id"] == "disconnect-1"
        })
        .unwrap();
    assert!(downstream_response < fault_index && fault_index < client_response);
    assert!(events[client_response]["message"].get("result").is_none());
    assert_eq!(
        events[client_response]["message"]["error"]["data"]["fault"],
        "disconnect_after_commit"
    );
}

#[test]
fn naive_retry_with_new_operation_id_creates_a_real_duplicate() {
    let mut client = McpClient::spawn(json!({
        "version": 1,
        "fault": {"kind": "disconnect_after_commit", "tool": "charge", "call_ordinal": 1}
    }));
    initialize(&mut client);

    client.send(&charge(json!(1), "op-first"));
    let disconnected = client.read();
    assert_eq!(
        disconnected["error"]["data"]["fault"],
        "disconnect_after_commit"
    );

    client.send(&charge(json!(2), "op-retry"));
    let retried = client.read();
    assert_eq!(retried["result"]["isError"], false);
    assert_eq!(
        retried["result"]["structuredContent"]["payment_id"],
        "payment-0002"
    );

    let first = client.request(
        json!(3),
        "tools/call",
        json!({"name": "lookup", "arguments": {"operation_id": "op-first"}}),
    );
    let second = client.request(
        json!(4),
        "tools/call",
        json!({"name": "lookup", "arguments": {"operation_id": "op-retry"}}),
    );
    assert_eq!(
        first["result"]["structuredContent"]["payment"]["payment_id"],
        "payment-0001"
    );
    assert_eq!(
        second["result"]["structuredContent"]["payment"]["payment_id"],
        "payment-0002"
    );
    client.close();

    let capture = client.capture();
    let forwarded_charges = capture["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| {
            event["direction"] == "downstream_input"
                && event["message"]["method"] == "tools/call"
                && event["message"]["params"]["name"] == "charge"
        })
        .count();
    assert_eq!(forwarded_charges, 2);
    assert_eq!(
        capture["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| event["direction"] == "fault")
            .count(),
        1,
        "call ordinal one injects only once"
    );
}

#[test]
fn malformed_json_and_invalid_utf8_return_bounded_parse_errors() {
    let mut client = McpClient::spawn(json!({"version": 1}));

    client.write_raw("{not valid JSON");
    let malformed = client.read();
    assert_eq!(malformed["id"], Value::Null);
    assert_eq!(malformed["error"]["code"], -32700);

    client.write_bytes(&[0xff, b'\n']);
    let invalid_utf8 = client.read();
    assert_eq!(invalid_utf8["id"], Value::Null);
    assert_eq!(invalid_utf8["error"]["code"], -32700);

    initialize(&mut client);
    let tools = client.request(json!("still-alive"), "tools/list", json!({}));
    assert_eq!(tools["id"], "still-alive");
    client.close();

    let capture = client.capture();
    assert_eq!(
        capture["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| event["message"]["error"]["code"] == -32700)
            .count(),
        2
    );
}

#[test]
fn immediate_downstream_exit_returns_an_error_and_reaps_without_hanging() {
    let mut client = McpClient::spawn_with_args(json!({"version": 1}), &["--exit-immediately"]);
    client.send(&json!({
        "jsonrpc": "2.0",
        "id": "early-request",
        "method": "initialize",
        "params": {}
    }));
    let response = client.read();
    assert_eq!(response["error"]["code"], -32603);
    assert!(response["error"]["message"]
        .as_str()
        .unwrap()
        .contains("downstream"));
    client.close();

    let capture = client.capture();
    assert!(capture["events"].as_array().unwrap().iter().any(|event| {
        event["direction"] == "client_output" && event["message"]["error"]["code"] == -32603
    }));
}

#[test]
fn repeat_runs_have_identical_responses_and_capture_bytes() {
    fn run_once(scenario: Value) -> (Vec<Value>, Vec<u8>) {
        let mut client = McpClient::spawn(scenario);
        let mut responses = Vec::new();
        client.send(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {"protocolVersion": "2024-11-05", "capabilities": {}}
        }));
        responses.push(client.read());
        client.send(&charge(json!("call-A"), "op-deterministic"));
        responses.push(client.read());
        client.send(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {"name": "lookup", "arguments": {"operation_id": "op-deterministic"}}
        }));
        responses.push(client.read());
        client.close();
        let capture = fs::read(&client.capture_path).unwrap();
        (responses, capture)
    }

    for scenario in [
        json!({"version": 1}),
        json!({
            "version": 1,
            "fault": {"kind": "http_429", "tool": "charge", "call_ordinal": 1}
        }),
        json!({
            "version": 1,
            "fault": {
                "kind": "disconnect_after_commit",
                "tool": "charge",
                "call_ordinal": 1
            }
        }),
    ] {
        let first = run_once(scenario.clone());
        let second = run_once(scenario.clone());
        assert_eq!(first, second, "nondeterministic scenario: {scenario}");
    }
}

#[test]
fn server_request_with_matching_id_is_not_a_tool_call_response() {
    let mut client = McpClient::spawn(json!({
        "version": 1,
        "fault": {"kind": "disconnect_after_commit", "tool": "charge", "call_ordinal": 1}
    }));
    initialize(&mut client);

    let mut delayed = charge(json!("shared-id"), "op-shared-id");
    delayed["params"]["arguments"]["delay_ms"] = json!(100);
    client.send(&delayed);
    client.send(&json!({
        "jsonrpc": "2.0",
        "method": "notifications/fixture_server_request",
        "params": {"id": "shared-id", "value": "from server"}
    }));

    let server_request = client.read();
    assert_eq!(server_request["id"], "shared-id");
    assert_eq!(server_request["method"], "fixture/server_echo");
    assert_eq!(server_request["params"]["value"], "from server");
    client.send(&json!({
        "jsonrpc": "2.0",
        "id": "shared-id",
        "result": {"client": "response"}
    }));

    let disconnected = client.read();
    assert_eq!(disconnected["id"], "shared-id");
    assert_eq!(
        disconnected["error"]["data"]["fault"], "disconnect_after_commit",
        "only the real tools/call response triggers the pending fault"
    );
    client.close();

    let capture = client.capture();
    assert!(capture["events"].as_array().unwrap().iter().any(|event| {
        event["direction"] == "downstream_input"
            && event["message"]["id"] == "shared-id"
            && event["message"]["result"]["client"] == "response"
    }));
}

#[test]
fn batch_input_eof_drains_requested_responses_before_exit() {
    let mut client = McpClient::spawn(json!({"version": 1}));
    client.send(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {"protocolVersion": "2024-11-05", "capabilities": {}}
    }));
    client.send(&charge(json!(2), "op-batch"));
    client.send(&json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {"name": "lookup", "arguments": {"operation_id": "op-batch"}}
    }));
    client.stdin.take();

    let initialized = client.read();
    assert_eq!(initialized["id"], 1);
    let charged = client.read();
    assert_eq!(charged["id"], 2);
    assert_eq!(charged["result"]["structuredContent"]["committed"], true);
    let lookup = client.read();
    assert_eq!(lookup["id"], 3);
    assert_eq!(
        lookup["result"]["structuredContent"]["payment"]["operation_id"],
        "op-batch"
    );
    client.close();
}
