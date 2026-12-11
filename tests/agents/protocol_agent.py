#!/usr/bin/env python3
import json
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
    if mode == "invalid_utf8":
        sys.stdout.buffer.write(b"\xff\n")
        sys.stdout.buffer.flush()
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
