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
        Self::spawn_configured(scenario, &[], downstream_args)
    }

    fn spawn_configured(scenario: Value, proxy_args: &[&str], downstream_args: &[&str]) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let scenario_path = directory.path().join("scenario.json");
        let capture_path = directory.path().join("capture.json");
        fs::write(&scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();
        Self::spawn_at(
            &scenario_path,
            &capture_path,
            directory,
            proxy_args,
            downstream_args,
        )
    }

    fn spawn_at(
        scenario_path: &Path,
        capture_path: &Path,
        directory: TempDir,
        proxy_args: &[&str],
        downstream_args: &[&str],
    ) -> Self {
        let binary = env!("CARGO_BIN_EXE_stressforge");
        let mut child = Command::new(binary)
            .arg("mcp-proxy")
            .arg("--scenario")
            .arg(scenario_path)
            .arg("--capture")
            .arg(capture_path)
            .args(proxy_args)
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

    fn close_draining(&mut self, timeout: Duration) -> (std::process::ExitStatus, usize, Duration) {
        self.stdin.take();
        let started = Instant::now();
        let mut messages = 0;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return (status, messages, started.elapsed());
            }
            if started.elapsed() >= timeout {
                panic!("proxy did not exit while draining downstream notifications");
            }
            match self.lines.recv_timeout(Duration::from_millis(10)) {
                Ok(Ok(Some(line))) => {
                    serde_json::from_str::<Value>(&line).unwrap();
                    messages += 1;
                }
                Ok(Ok(None)) => thread::sleep(Duration::from_millis(10)),
                Ok(Err(error)) => panic!("proxy stdout read failed: {error}"),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(error) => panic!("proxy output channel failed: {error}"),
            }
        }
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

fn wait_bounded(child: &mut Child, timeout: Duration) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return Some(status);
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(10));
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
fn real_proxy_preserves_ids_and_observed_order_with_multiple_in_flight_calls() {
    let mut client = McpClient::spawn(json!({"version": 1}));
    initialize(&mut client);
    for (id, operation, delay) in [
        ("slow-a", "op-a", 120),
        ("slow-b", "op-b", 80),
        ("slow-c", "op-c", 40),
    ] {
        let mut request = charge(json!(id), operation);
        request["params"]["arguments"]["delay_ms"] = json!(delay);
        client.send(&request);
    }
    client.send(&json!({
        "jsonrpc": "2.0",
        "id": 99,
        "method": "tools/call",
        "params": {"name": "lookup", "arguments": {"operation_id": "op-missing"}}
    }));
    let responses = (0..4).map(|_| client.read()).collect::<Vec<_>>();
    let observed_ids = responses
        .iter()
        .map(|response| response["id"].clone())
        .collect::<Vec<_>>();
    let mut sorted_observed = observed_ids.clone();
    let mut expected_ids = vec![json!(99), json!("slow-a"), json!("slow-b"), json!("slow-c")];
    sorted_observed.sort_by_key(ToString::to_string);
    expected_ids.sort_by_key(ToString::to_string);
    assert_eq!(sorted_observed, expected_ids);
    for response in &responses {
        let expected_operation = match response["id"].as_str() {
            Some("slow-a") => "op-a",
            Some("slow-b") => "op-b",
            Some("slow-c") => "op-c",
            _ => {
                assert_eq!(response["id"], json!(99));
                assert_eq!(
                    response["result"]["structuredContent"]["payment"],
                    Value::Null
                );
                continue;
            }
        };
        assert_eq!(
            response["result"]["structuredContent"]["operation_id"],
            expected_operation
        );
    }
    assert!(client.close().success());
    let capture = client.capture();
    let output_ids = capture["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["direction"] == "client_output" && !event["message"]["id"].is_null())
        .map(|event| event["message"]["id"].clone())
        .collect::<Vec<_>>();
    assert_eq!(&output_ids[output_ids.len() - 4..], observed_ids);
}

#[test]
fn support_matrix_does_not_overclaim_proxy_cancellation() {
    let documentation = include_str!("../docs/MCP-CONFORMANCE.md");
    assert!(documentation.contains("The proxy does not suppress a late downstream response"));
    assert!(documentation
        .contains("the checked-in fixture chooses to suppress cancelled delayed calls"));
    assert!(!documentation.contains("A known pending response is suppressed"));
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
        "Authorization": "fixture-Authorization-value",
        "authorization": "fixture-authorization-value",
        "api_key": "fixture-api-key-value",
        "apiKey": "fixture-apiKey-value",
        "api-key": "fixture-api-dash-key-value",
        "API-KEY": "fixture-upper-api-key-value",
        "password": "fixture-password-value",
        "passwd": "fixture-passwd-value",
        "secret": "fixture-secret-value",
        "token": "fixture-token-value",
        "access_token": "fixture-access-token-value",
        "Access-Token": "fixture-access-dash-token-value",
        "refreshToken": "fixture-refresh-token-value",
        "client_secret": "fixture-client-secret-value",
        "Client-Secret": "fixture-client-dash-secret-value",
        "id_token": "fixture-id-token-value",
        "privateKey": "fixture-private-key-value",
        "cookie": "fixture-cookie-value",
        "Set-Cookie": "fixture-set-cookie-value",
        "x-api-key": "fixture-x-api-key-value",
        "X_API_KEY": "fixture-x-underscore-api-key-value",
        "token_type": "fixture-token-type-is-not-secret",
        "nested": [{
            "AUTHORIZATION": "fixture-nested-authorization-value",
            "safe": {"REFRESH-TOKEN": "fixture-nested-refresh-token-value", "visible": 42}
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
        for (key, value) in sensitive.as_object().unwrap() {
            if key != "visible" && key != "nested" && key != "token_type" {
                assert!(
                    !encoded.contains(value.as_str().unwrap()),
                    "unredacted capture value for {key}: {value}"
                );
            }
        }
        for value in [
            "fixture-nested-authorization-value",
            "fixture-nested-refresh-token-value",
        ] {
            assert!(
                !encoded.contains(value),
                "unredacted capture value: {value}"
            );
        }
    }
    let captured = &events[0]["message"]["params"];
    for key in sensitive.as_object().unwrap().keys() {
        if key != "visible" && key != "nested" && key != "token_type" {
            assert_eq!(captured[key], "[REDACTED]", "capture key {key}");
        }
    }
    assert_eq!(captured["token_type"], "fixture-token-type-is-not-secret");
    assert_eq!(captured["nested"][0]["AUTHORIZATION"], "[REDACTED]");
    assert_eq!(captured["nested"][0]["safe"]["REFRESH-TOKEN"], "[REDACTED]");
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
fn newline_free_oversized_client_line_fails_bounded_and_later_input_survives() {
    let mut client =
        McpClient::spawn_configured(json!({"version": 1}), &["--max-line-bytes", "64"], &[]);
    client.write_bytes(&[b'x'; 65]);
    let error = client.read();
    assert_eq!(error["error"]["code"], -32700);
    assert!(error["error"]["message"]
        .as_str()
        .unwrap()
        .contains("maximum line size"));

    client.write_bytes(b"\n");
    let echoed = client.request(json!(1), "fixture/echo", Value::Null);
    assert_eq!(echoed["result"], Value::Null);
    assert!(client.close().success());
    assert!(client.capture_path.exists());
}

#[test]
fn newline_free_oversized_downstream_line_fails_bounded_and_saves_capture() {
    let mut client = McpClient::spawn_configured(
        json!({"version": 1}),
        &["--max-line-bytes", "64"],
        &["--raw-stdout-bytes", "65"],
    );
    let error = client.read();
    assert_eq!(error["error"]["code"], -32603);
    assert!(error["error"]["message"]
        .as_str()
        .unwrap()
        .contains("maximum line size"));
    assert!(!client.close().success());
    assert!(client.capture_path.exists());
}

#[test]
fn valid_client_line_at_exact_configured_boundary_is_forwarded() {
    const LIMIT: usize = 256;
    let mut message = json!({
        "jsonrpc": "2.0",
        "id": "boundary",
        "method": "fixture/echo",
        "params": {"padding": ""}
    });
    let base = serde_json::to_vec(&message).unwrap().len();
    message["params"]["padding"] = json!("x".repeat(LIMIT - base));
    assert_eq!(serde_json::to_vec(&message).unwrap().len(), LIMIT);

    let mut client =
        McpClient::spawn_configured(json!({"version": 1}), &["--max-line-bytes", "256"], &[]);
    client.send(&message);
    let response = client.read();
    assert_eq!(response["id"], "boundary");
    assert_eq!(
        response["result"]["padding"].as_str().unwrap().len(),
        LIMIT - base
    );
    assert!(client.close().success());
}

#[test]
fn real_proxy_capture_event_limit_fails_closed_with_a_valid_capture_prefix() {
    let mut client =
        McpClient::spawn_configured(json!({"version": 1}), &["--max-capture-events", "2"], &[]);
    client.send(&json!({
        "jsonrpc": "2.0",
        "id": "event-cap",
        "method": "fixture/echo",
        "params": {"value": "event cap"}
    }));
    assert!(!client.close().success());
    let capture = client.capture();
    assert_eq!(capture["format"], "stressforge-mcp-capture/v1");
    assert_eq!(capture["events"].as_array().unwrap().len(), 2);
}

#[test]
fn real_proxy_capture_byte_limit_fails_closed_without_panicking() {
    let mut client =
        McpClient::spawn_configured(json!({"version": 1}), &["--max-capture-bytes", "128"], &[]);
    client.send(&json!({
        "jsonrpc": "2.0",
        "id": "byte-cap",
        "method": "fixture/echo",
        "params": {"value": "this capture cannot fit the configured byte cap"}
    }));
    assert!(!client.close().success());
    let metadata = fs::metadata(&client.capture_path).unwrap();
    assert!(metadata.len() <= 128);
    let capture = client.capture();
    assert_eq!(capture["format"], "stressforge-mcp-capture/v1");
    assert!(capture["events"].as_array().unwrap().is_empty());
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
fn duplicate_in_flight_id_is_rejected_without_disturbing_original_fault_or_id_types() {
    let mut client = McpClient::spawn(json!({
        "version": 1,
        "fault": {"kind": "disconnect_after_commit", "tool": "charge", "call_ordinal": 1}
    }));

    let mut original = charge(json!(1), "op-duplicate-id");
    original["params"]["arguments"]["delay_ms"] = json!(150);
    client.send(&original);
    client.send(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "fixture/echo",
        "params": {"marker": "duplicate-must-not-forward"}
    }));
    let duplicate = client.read();
    assert_eq!(duplicate["id"], 1);
    assert_eq!(duplicate["error"]["code"], -32600);
    assert!(duplicate["error"]["message"]
        .as_str()
        .unwrap()
        .contains("duplicate in-flight request ID"));

    client.send(&json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "fixture/echo",
        "params": {"marker": "string-id-is-distinct"}
    }));
    let string_id = client.read();
    assert_eq!(string_id["id"], "1");
    assert_eq!(string_id["result"]["marker"], "string-id-is-distinct");

    let disconnected = client.read();
    assert_eq!(disconnected["id"], 1);
    assert_eq!(disconnected["error"]["code"], -32001);
    assert_eq!(
        disconnected["error"]["data"]["fault"],
        "disconnect_after_commit"
    );

    let later = client.request(
        json!(1),
        "fixture/echo",
        json!({"marker": "later-request-is-clean"}),
    );
    assert_eq!(later["result"]["marker"], "later-request-is-clean");
    assert!(later.get("error").is_none(), "stale fault hit later ID");
    client.close();

    let capture = client.capture();
    let events = capture["events"].as_array().unwrap();
    assert!(!events.iter().any(|event| {
        event["direction"] == "downstream_input"
            && event["message"]["params"]["marker"] == "duplicate-must-not-forward"
    }));
    assert_eq!(
        events
            .iter()
            .filter(|event| event["direction"] == "fault")
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| {
                event["direction"] == "client_output" && event["message"]["error"]["code"] == -32001
            })
            .count(),
        1
    );
}

#[test]
fn continuous_downstream_notifications_cannot_restart_absolute_eof_grace() {
    let mut client = McpClient::spawn_configured(
        json!({"version": 1}),
        &["--shutdown-grace-ms", "100"],
        &["--flood-after-eof"],
    );

    let (status, notifications, elapsed) = client.close_draining(Duration::from_secs(5));
    assert!(notifications >= 3, "fixture did not sustain notifications");
    assert!(!status.success(), "overdue cleanup should report an error");
    assert!(
        elapsed < Duration::from_secs(4),
        "absolute 100ms grace plus bounded reaping took {elapsed:?}"
    );
    assert!(client.capture_path.exists());
}

#[test]
fn slow_response_within_configured_eof_grace_drains_successfully() {
    let mut client =
        McpClient::spawn_configured(json!({"version": 1}), &["--shutdown-grace-ms", "500"], &[]);
    let mut delayed = charge(json!("within-grace"), "op-within-grace");
    delayed["params"]["arguments"]["delay_ms"] = json!(100);
    client.send(&delayed);
    client.stdin.take();

    let response = client.read();
    assert_eq!(response["id"], "within-grace");
    assert_eq!(response["result"]["isError"], false);
    assert!(client.close().success());
}

#[test]
fn overdue_response_after_eof_grace_returns_bounded_error_and_reaps() {
    let mut client =
        McpClient::spawn_configured(json!({"version": 1}), &["--shutdown-grace-ms", "50"], &[]);
    let mut delayed = charge(json!("overdue"), "op-overdue");
    delayed["params"]["arguments"]["delay_ms"] = json!(200);
    client.send(&delayed);
    client.stdin.take();

    let response = client.read();
    assert_eq!(response["id"], "overdue");
    assert_eq!(response["error"]["code"], -32603);
    assert!(response["error"]["message"]
        .as_str()
        .unwrap()
        .contains("shutdown grace"));
    assert!(!client.close().success());
    assert!(client.capture_path.exists());
}

#[test]
fn unread_client_output_exceeding_pipe_capacity_fails_and_reaps_within_six_seconds() {
    let directory = tempfile::tempdir().unwrap();
    let scenario_path = directory.path().join("scenario.json");
    let capture_path = directory.path().join("capture.json");
    fs::write(
        &scenario_path,
        serde_json::to_vec(&json!({"version": 1})).unwrap(),
    )
    .unwrap();
    let binary = env!("CARGO_BIN_EXE_stressforge");
    let mut child = Command::new(binary)
        .arg("mcp-proxy")
        .arg("--scenario")
        .arg(scenario_path)
        .arg("--capture")
        .arg(&capture_path)
        .arg("--shutdown-grace-ms")
        .arg("10000")
        .arg("--")
        .arg(binary)
        .arg("mcp-fixture")
        .arg("--flood-after-eof")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    child.stdin.take();

    let started = Instant::now();
    let Some(status) = wait_bounded(&mut child, Duration::from_secs(6)) else {
        child.kill().unwrap();
        child.wait().unwrap();
        panic!("proxy remained blocked on unread client stdout for six seconds");
    };
    assert!(started.elapsed() < Duration::from_secs(6));
    assert!(
        !status.success(),
        "a blocked client writer must fail closed"
    );
    let capture: Value = serde_json::from_str(&fs::read_to_string(capture_path).unwrap()).unwrap();
    let forwarded = capture["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| {
            event["direction"] == "client_output"
                && event["message"]["method"] == "notifications/fixture_flood"
        })
        .count();
    assert!(forwarded > 0, "no flood output reached the blocked writer");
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

#[test]
fn raw_capture_v2_records_only_bounded_redacted_metadata_for_invalid_utf8() {
    fn run_once() -> Vec<u8> {
        let mut client = McpClient::spawn_configured(
            json!({"version": 1}),
            &["--raw-capture"],
            &["--raw-stdout-secret"],
        );
        let error = client.read();
        assert_eq!(error["error"]["code"], -32603);
        assert!(!client.close().success());
        let capture = client.capture();
        assert_eq!(capture["format"], "stressforge-mcp-capture/v2");
        assert_eq!(capture["version"], 2);
        let raw = capture["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|event| event.get("raw_bytes").is_some())
            .unwrap();
        assert_eq!(raw["direction"], "downstream_output");
        assert_eq!(
            raw["raw_bytes"]["source_bytes"],
            b"token=fixture-raw-secret\xff".len()
        );
        assert_eq!(raw["raw_bytes"]["valid_utf8"], false);
        assert_eq!(raw["raw_bytes"]["discarded"], false);
        assert_eq!(raw["raw_bytes"]["redacted"], true);
        assert_eq!(raw["raw_bytes"]["sha256"].as_str().unwrap().len(), 64);
        let bytes = fs::read(&client.capture_path).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("fixture-raw-secret"));
        bytes
    }
    assert_eq!(run_once(), run_once());
}

#[test]
fn raw_capture_v2_marks_oversized_lines_discarded_without_payload_bytes() {
    let mut client = McpClient::spawn_configured(
        json!({"version": 1}),
        &["--max-line-bytes", "64", "--raw-capture"],
        &["--raw-stdout-bytes", "65"],
    );
    assert_eq!(client.read()["error"]["code"], -32603);
    assert!(!client.close().success());
    let capture = client.capture();
    let raw = capture["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event.get("raw_bytes").is_some())
        .unwrap();
    assert_eq!(raw["raw_bytes"]["source_bytes"], Value::Null);
    assert_eq!(raw["raw_bytes"]["sha256"], Value::Null);
    assert_eq!(raw["raw_bytes"]["discarded"], true);
    assert_eq!(raw["raw_bytes"]["redacted"], true);
}

#[cfg(unix)]
#[test]
fn capture_atomic_write_does_not_follow_a_destination_symlink() {
    use std::os::unix::fs::symlink;

    let directory = tempfile::tempdir().unwrap();
    let scenario = directory.path().join("scenario.json");
    let capture = directory.path().join("capture.json");
    let victim = directory.path().join("victim");
    fs::write(
        &scenario,
        serde_json::to_vec(&json!({"version": 1})).unwrap(),
    )
    .unwrap();
    fs::write(&victim, "unchanged").unwrap();
    symlink(&victim, &capture).unwrap();
    let mut client = McpClient::spawn_at(&scenario, &capture, directory, &[], &[]);
    client.send(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}));
    assert_eq!(client.read()["id"], 1);
    assert!(client.close().success());
    assert_eq!(fs::read_to_string(victim).unwrap(), "unchanged");
    assert!(fs::symlink_metadata(capture).unwrap().file_type().is_file());
}
