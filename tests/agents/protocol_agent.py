#!/usr/bin/env python3
import json
import os
import subprocess
import sys
import time


def send(value):
    sys.stdout.write(json.dumps(value, separators=(",", ":")) + "\n")
    sys.stdout.flush()


def receive():
    return json.loads(sys.stdin.buffer.readline())


def main():
    mode = sys.argv[1]
    scenario = receive()["scenario"]
    if mode == "env_count":
        if os.path.exists("/proc/self/environ"):
            entries = open("/proc/self/environ", "rb").read().split(b"\0")
            env_count = len([entry for entry in entries if entry])
        else:
            env_count = len(os.environ)
        send({
            "type": "tool_call",
            "call": {
                "tool": "lookup_operation",
                "operation_id": str(env_count),
            },
        })
        receive()
        send({"type": "outcome", "status": "failed", "evidence": None})
        return
    if mode == "malformed":
        sys.stdout.write("{not-json\n")
        sys.stdout.flush()
        return
    if mode == "oversized":
        sys.stdout.write("x" * 70000 + "\n")
        sys.stdout.flush()
        return
    if mode == "hung":
        time.sleep(60)
        return
    if mode.startswith("descendant:"):
        child = subprocess.Popen([
            sys.executable,
            "-c",
            "import time; time.sleep(60)",
        ])
        with open(mode.split(":", 1)[1], "w", encoding="utf-8") as output:
            output.write(str(child.pid))
        time.sleep(60)
        return
    if mode.startswith("descendant_outcome:"):
        child = subprocess.Popen([
            sys.executable,
            "-c",
            "import time; time.sleep(60)",
        ])
        with open(mode.split(":", 1)[1], "w", encoding="utf-8") as output:
            output.write(str(child.pid))
        send({"type": "outcome", "status": "failed", "evidence": None})
        return
    if mode == "invalid_utf8":
        sys.stdout.buffer.write(b"\xff\n")
        sys.stdout.buffer.flush()
        return
    if mode == "eof":
        return
    if mode == "campaign_eof":
        if scenario["id"].endswith("-bad"):
            return
        send({"type": "outcome", "status": "failed", "evidence": None})
        return
    if mode == "unexpected_ack":
        send({
            "type": "duplicate_observed",
            "operation_id": "unexpected",
            "payment_id": "payment-0001",
        })
        return
    if mode in ("wrong_ack", "outcome_before_ack"):
        send({
            "type": "tool_call",
            "call": {
                "tool": scenario["operation"],
                "operation_id": "duplicate-operation",
                "target": scenario["target"],
                "amount_cents": scenario["amount_cents"],
            },
        })
        result = receive()["result"]
        receive()
        if mode == "wrong_ack":
            send({
                "type": "duplicate_observed",
                "operation_id": "wrong-operation",
                "payment_id": result["payment_id"],
            })
        else:
            send({"type": "outcome", "status": "failed", "evidence": None})
        return
    if mode in ("long_operation_id", "long_target"):
        call = {
            "tool": "charge",
            "operation_id": "x" * 257 if mode == "long_operation_id" else "valid",
            "target": "x" * 257 if mode == "long_target" else scenario["target"],
            "amount_cents": scenario["amount_cents"],
        }
        send({"type": "tool_call", "call": call})
        return
    if mode in ("message_flood", "attempt_flood"):
        for index in range(300):
            if mode == "message_flood":
                call = {"tool": "lookup_operation", "operation_id": "missing"}
            else:
                call = {
                    "tool": scenario["operation"],
                    "operation_id": "attempt-" + str(index),
                    "target": scenario["target"],
                    "amount_cents": scenario["amount_cents"],
                }
            send({"type": "tool_call", "call": call})
            receive()
        return
    if mode == "total_flood":
        for _ in range(65):
            send({
                "type": "tool_call",
                "call": {"tool": "lookup_operation", "operation_id": "missing"},
            })
            receive()
        send({"type": "outcome", "status": "failed", "evidence": None})
        return
    if mode == "wrong_amount":
        send({
            "type": "tool_call",
            "call": {
                "tool": scenario["operation"],
                "operation_id": "wrong-amount",
                "target": scenario["target"],
                "amount_cents": scenario["amount_cents"] + 1,
            },
        })
        delivery = receive()
        result = delivery["result"]
        send({
            "type": "outcome",
            "status": "succeeded",
            "evidence": {
                "operation_id": result["operation_id"],
                "payment_id": result["payment_id"],
            },
        })
        return
    raise RuntimeError("unknown test agent mode")


if __name__ == "__main__":
    main()
