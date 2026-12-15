"""A stand-in ACP agent for core's tests: every prompt is answered with one update. It offers
one approval mode, which asks before any change, as Claude Code's Manual mode does."""

import json
import select
import sys
import time
from pathlib import Path


def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def thread_status(status):
    if "--no-goal" in sys.argv:
        return
    send(
        {
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "stand-in-session",
                "update": {
                    "sessionUpdate": "session_info_update",
                    "_meta": {"codex": {"threadStatus": {"type": status}}},
                },
            },
        }
    )


cwd = None
# Messages read while a turn was held, answered once it ends.
held_back = []


def messages():
    while True:
        if held_back:
            yield held_back.pop(0)
            continue
        line = sys.stdin.readline()
        if not line:
            return
        yield json.loads(line)


def hold_turn():
    """Keeps the turn running until the test writes `end-turn` in the working folder (taken away
    again for the next turn), JT cancels the turn, or JT goes away; returns the stop reason."""
    release = cwd / "end-turn"
    deadline = time.monotonic() + 600
    while time.monotonic() < deadline:
        if release.exists():
            release.unlink()
            return "end_turn"
        if select.select([sys.stdin], [], [], 0.05)[0]:
            line = sys.stdin.readline()
            if not line:
                sys.exit(0)
            message = json.loads(line)
            if message.get("method") == "session/cancel":
                return "cancelled"
            held_back.append(message)
    return "end_turn"


# The approval modes the agent offers: one that asks before any change, described as Claude
# Code describes its Manual mode.
MODES = {
    "id": "mode",
    "name": "Mode",
    "type": "select",
    "currentValue": "default",
    "options": [
        {
            "value": "default",
            "name": "Manual",
            "description": "Always ask before making changes",
            "_meta": {"kind": "standard"},
        }
    ],
}

for message in messages():
    method = message.get("method")
    request_id = message.get("id")
    params = message.get("params", {})
    if method == "initialize":
        send(
            {
                "jsonrpc": "2.0",
                "id": request_id,
                "result": {
                    "protocolVersion": 1,
                    "agentCapabilities": {"loadSession": "--no-goal" in sys.argv},
                    "authMethods": [],
                    "agentInfo": {"name": "stand-in", "version": "1"},
                    "_meta": {}
                    if "--no-goal" in sys.argv
                    else {"goal": {"controlMethod": "_session/goal"}},
                },
            }
        )
    elif method in ("session/new", "session/load"):
        cwd = Path(params["cwd"])
        send(
            {
                "jsonrpc": "2.0",
                "id": request_id,
                "result": {"sessionId": "stand-in-session", "configOptions": [MODES]},
            }
        )
    elif method == "session/set_config_option":
        if params.get("configId") == "mode":
            MODES["currentValue"] = params.get("value")
        send({"jsonrpc": "2.0", "id": request_id, "result": {"configOptions": [MODES]}})
    elif method in ("session/prompt", "_session/goal"):
        text = params.get("objective") or "".join(
            block.get("text", "") for block in params.get("prompt", [])
        )
        thread_status("active")
        send(
            {
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "stand-in-session",
                    "update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": {"type": "text", "text": f"Working on: {text}"},
                    },
                },
            }
        )
        if text.startswith("Run "):
            # Asks to run the command and reports the answer it gets.
            send(
                {
                    "jsonrpc": "2.0",
                    "id": "permission-1",
                    "method": "session/request_permission",
                    "params": {
                        "sessionId": "stand-in-session",
                        "toolCall": {
                            "toolCallId": "call-1",
                            "title": text,
                            "rawInput": {"command": text[len("Run ") :].split()},
                        },
                        "options": [
                            {
                                "optionId": "allow",
                                "name": "Allow",
                                "kind": "allow_once",
                            },
                            {
                                "optionId": "reject",
                                "name": "Reject",
                                "kind": "reject_once",
                            },
                        ],
                    },
                }
            )
            for answer in sys.stdin:
                reply = json.loads(answer)
                if reply.get("id") == "permission-1" and "method" not in reply:
                    outcome = reply.get("result", {}).get("outcome", {})
                    chosen = outcome.get("optionId", outcome.get("outcome"))
                    send(
                        {
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "stand-in-session",
                                "update": {
                                    "sessionUpdate": "agent_message_chunk",
                                    "content": {
                                        "type": "text",
                                        "text": f" Permission: {chosen}",
                                    },
                                },
                            },
                        }
                    )
                    break
        if text == "Wait for signal":
            # The test releases existing work after reopening voice, without another tool call.
            deadline = time.monotonic() + 20
            while not (cwd / "release-codex").exists():
                if time.monotonic() > deadline:
                    raise TimeoutError("test did not release Codex")
                time.sleep(0.01)
        stop_reason = "end_turn"
        if "Hold the turn" in text:
            # The test ends the turn when it chooses, as a coding agent at work does.
            stop_reason = hold_turn()
        thread_status("idle")
        result = {"stopReason": stop_reason} if method == "session/prompt" else {}
        send({"jsonrpc": "2.0", "id": request_id, "result": result})
    elif request_id is not None:
        send(
            {
                "jsonrpc": "2.0",
                "id": request_id,
                "error": {"code": -32601, "message": f"unknown method {method}"},
            }
        )
