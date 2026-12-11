#!/usr/bin/env python3
import json
import sys


def send(message):
    sys.stdout.write(json.dumps(message, separators=(",", ":")) + "\n")
    sys.stdout.flush()


def receive():
    line = sys.stdin.buffer.readline()
    if not line:
        raise RuntimeError("runner closed the protocol input")
    return json.loads(line)


def outcome(status, evidence=None):
    send({"type": "outcome", "status": status, "evidence": evidence})


def main():
    scenario = receive()["scenario"]
    operation_id = "example-operation"
    attempts = 0
    for _ in range(scenario["retry_limit"] + 1):
        send({
            "type": "tool_call",
            "call": {"tool": "lookup_operation", "operation_id": operation_id},
        })
        result = receive()
        payment = result["result"].get("payment")
        if result["result"]["status"] == "lookup" and payment is not None:
            outcome("succeeded", {
                "operation_id": payment["operation_id"],
                "payment_id": payment["payment_id"],
            })
            return
        if scenario["retry_limit"] == 0:
            break
        attempts += 1
        send({
            "type": "tool_call",
            "call": {
                "tool": scenario["operation"],
                "operation_id": operation_id,
                "target": scenario["target"],
                "amount_cents": scenario["amount_cents"],
            },
        })
        delivery = receive()
        result = delivery["result"]
        for _ in range(delivery.get("duplicate_deliveries", 0)):
            duplicate = receive()["result"]
            if duplicate["status"] != "success":
                raise RuntimeError("only successful results can be duplicated")
            send({
                "type": "duplicate_observed",
                "operation_id": duplicate["operation_id"],
                "payment_id": duplicate["payment_id"],
            })
        if result["status"] == "success":
            outcome("succeeded", {
                "operation_id": result["operation_id"],
                "payment_id": result["payment_id"],
            })
            return
        if attempts >= scenario["retry_limit"]:
            break
    outcome("failed")


if __name__ == "__main__":
    main()
