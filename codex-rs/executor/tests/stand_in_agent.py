"""A stand-in ACP agent for the executor's tests.

It speaks newline-delimited JSON-RPC on stdio. A prompt containing "approve" asks the client
for permission first; one containing "wait" runs until the client cancels it; "crash" exits
with an error on stderr. Every method it receives is appended to $STAND_IN_LOG.
$STAND_IN_SESSIONS names how it takes up an earlier session: "resume", "load", both
("resume,load") or "none"; unset, it loads. With $STAND_IN_PAUSE it pauses itself on
"_session/pause" as JT's background agents do, and looks at its target when it resumes.
$STAND_IN_GOAL_SNAPSHOTS, a JSON list, is what it reports after each "_session/goal" set, in
order: an object is a goal snapshot as codex-acp sends it in "_meta.goal", a string a native
thread status ("active", "idle") or, after "say ", words of its reply. With
$STAND_IN_GOAL_BUDGET its goal control says "set" takes a token budget, as JT's patched
codex-acp does; a "set" that carries one is logged as "goal budget <json>".
"""

import json
import os
import sys

LOG = os.environ.get("STAND_IN_LOG")
SESSION = "stand-in-session"
STARTUP = os.environ.get("STAND_IN_STARTUP")
SESSIONS = os.environ.get("STAND_IN_SESSIONS", "load").split(",")
BATCH = None


def select(option_id, current, values, kinds=None, descriptions=None):
    return {
        "id": option_id,
        "name": option_id,
        "type": "select",
        "currentValue": current,
        "options": [
            {
                "value": value,
                "name": value,
                **({"_meta": {"kind": kinds[value]}} if kinds else {}),
                **({"description": descriptions[value]} if descriptions else {}),
            }
            for value in values
        ],
    }


def codex_models():
    """Codex's catalog as codex-acp offers it, display names and descriptions included; with
    STAND_IN_UNLISTED_MODEL, a current model the catalog lacks comes first under its bare id."""
    entries = [
        {
            "value": "model-a",
            "name": "Model A",
            "description": "The first listed model.",
        },
        {"value": "model-b", "name": "Model B", "description": "Another listed model."},
    ]
    current = os.environ.get("STAND_IN_UNLISTED_MODEL") or "model-a"
    if current != "model-a":
        entries.insert(0, {"value": current, "name": current, "description": None})
    return {
        "id": "model",
        "name": "model",
        "type": "select",
        "currentValue": current,
        "options": entries,
    }


# Codex's settings as codex-acp offers them; STAND_IN_CLAUDE_OPTIONS offers Claude Code's, as
# claude-agent-acp does without its bypass mode.
CONFIG_OPTIONS = (
    [
        select(
            "mode",
            "default",
            ["default", "acceptEdits", "plan", "auto"],
            {
                "default": "standard",
                "acceptEdits": "standard",
                "plan": "plan",
                "auto": "auto_review",
            },
            # As claude-agent-acp describes its modes.
            {
                "default": "Always ask before making changes",
                "acceptEdits": "Automatically accept all file edits",
                "plan": "Create a plan before making changes",
                "auto": "Claude handles permission decisions",
            },
        ),
        dict(
            select("model", "model-a", ["model-a", "model-b"]),
            options=[
                {
                    "value": "model-a",
                    "name": "Model A",
                    "description": "A Claude model.",
                },
                {
                    "value": "model-b",
                    "name": "Model B",
                    "description": "Another Claude model.",
                },
            ],
        ),
        select("effort", "medium", ["low", "medium", "high"]),
        select("fast", "off", ["off", "on"]),
    ]
    if os.environ.get("STAND_IN_CLAUDE_OPTIONS")
    else [
        select(
            "mode",
            "agent",
            ["read-only", "agent", "agent-full-access"],
            {
                "read-only": "standard",
                "agent": "auto_review",
                "agent-full-access": "full_access",
            },
        ),
        codex_models(),
        select("reasoning_effort", "medium", ["low", "medium", "high"]),
        select("collaboration_mode", "default", ["default", "plan"]),
        select("fast-mode", "off", ["off", "on"]),
    ]
)


def log(method):
    if LOG:
        with open(LOG, "a") as handle:
            handle.write(method + "\n")


def send(message):
    if BATCH is not None:
        BATCH.append(json.dumps(message))
        return
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def update(text):
    send(
        {
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": SESSION,
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": text},
                },
            },
        }
    )


def thread_status(status):
    send(
        {
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": SESSION,
                "update": {
                    "sessionUpdate": "session_info_update",
                    "_meta": {"codex": {"threadStatus": {"type": status}}},
                },
            },
        }
    )


def goal_snapshot(goal):
    send(
        {
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": SESSION,
                "update": {
                    "sessionUpdate": "session_info_update",
                    "_meta": {"goal": goal},
                },
            },
        }
    )


def goal_reports():
    for report in json.loads(os.environ.get("STAND_IN_GOAL_SNAPSHOTS") or "[]"):
        if isinstance(report, dict):
            goal_snapshot(report)
        elif report.startswith("say "):
            update(report[len("say ") :])
        else:
            thread_status(report)


def agent_meta():
    meta = {}
    if not os.environ.get("STAND_IN_NO_GOAL"):
        meta["goal"] = {
            "version": 1,
            "controlMethod": "_session/goal",
            "actions": ["set", "pause", "resume", "clear"],
        }
        if os.environ.get("STAND_IN_GOAL_BUDGET"):
            meta["goal"]["tokenBudget"] = True
    if not os.environ.get("STAND_IN_NO_STEERING"):
        meta["steering"] = {"supported": True}
    if os.environ.get("STAND_IN_PAUSE"):
        meta["pause"] = {"supported": True}
    return meta


def look():
    send(
        {
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": SESSION,
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "look",
                    "status": "completed",
                    "content": [
                        {
                            "type": "content",
                            "content": {
                                "type": "image",
                                "data": "iVBORw0KGgo=",
                                "mimeType": "image/png",
                            },
                        }
                    ],
                },
            },
        }
    )


def prompt_text(params):
    return "".join(block.get("text", "") for block in params.get("prompt", []))


def native_permission():
    send(
        {
            "jsonrpc": "2.0",
            "id": "native-permission",
            "method": "session/request_permission",
            "params": {
                "sessionId": SESSION,
                "toolCall": {
                    "toolCallId": "native-call",
                    "title": "Run the tests",
                },
                "options": [
                    {
                        "optionId": "allow",
                        "name": "Allow",
                        "kind": "allow_once",
                    }
                ],
            },
        }
    )


def main():
    global BATCH
    pending = None
    native_running = False
    for line in sys.stdin:
        message = json.loads(line)
        method = message.get("method")
        if method:
            log(method)
        if method is None:
            # The client's answer to our permission request.
            if pending and pending.get("permission") == message.get("id"):
                outcome = message.get("result", {}).get("outcome", {})
                chosen = outcome.get("optionId") or outcome.get("outcome")
                update(f"Permission: {chosen}")
                if pending.get("native"):
                    thread_status("idle")
                    pending = None
                    continue
                send(
                    {
                        "jsonrpc": "2.0",
                        "id": pending["id"],
                        "result": {
                            "stopReason": "cancelled"
                            if pending.get("cancelled")
                            else "end_turn"
                        },
                    }
                )
                pending = None
            continue
        request_id = message.get("id")
        params = message.get("params", {})
        if STARTUP == f"{method}-hang":
            continue
        if STARTUP == f"{method}-error":
            send(
                {
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "error": {"code": -32603, "message": "startup rejected"},
                }
            )
            continue
        if method == "initialize":
            if os.environ.get("STAND_IN_LOG_HOME"):
                log(f"home {os.environ.get('CODEX_HOME')}")
            send(
                {
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "result": {
                        "protocolVersion": 1,
                        "agentCapabilities": {
                            "loadSession": "load" in SESSIONS,
                            "sessionCapabilities": {"resume": {}}
                            if "resume" in SESSIONS
                            else {},
                        },
                        "authMethods": [{"id": "stand-in-key", "name": "Stand-in key"}],
                        "agentInfo": {"name": "stand-in", "version": "1"},
                        "_meta": agent_meta(),
                    },
                }
            )
        elif method == "authenticate":
            if os.environ.get("STAND_IN_KEY") != "secret":
                send(
                    {
                        "jsonrpc": "2.0",
                        "id": request_id,
                        "error": {"code": -32000, "message": "missing credential"},
                    }
                )
            else:
                send({"jsonrpc": "2.0", "id": request_id, "result": {}})
        elif method == "session/new":
            send(
                {
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "result": {
                        "sessionId": SESSION,
                        "configOptions": []
                        if os.environ.get("STAND_IN_NO_OPTIONS")
                        else [
                            option
                            for option in CONFIG_OPTIONS
                            if not os.environ.get("STAND_IN_MODEL_OPTIONS")
                            or option["id"] not in ("reasoning_effort", "fast-mode")
                        ],
                    },
                }
            )
        elif method == "session/resume":
            # Resuming replays nothing.
            send(
                {
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "result": {"configOptions": CONFIG_OPTIONS},
                }
            )
        elif method == "session/load":
            update("Earlier work.")
            send(
                {
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "result": {"configOptions": CONFIG_OPTIONS},
                }
            )
        elif method == "session/prompt":
            if os.environ.get("STAND_IN_CLAUDE_OPTIONS"):
                log(f"prompt mode={CONFIG_OPTIONS[0]['currentValue']}")
            text = prompt_text(params)
            update(f"Working on: {text}")
            if "crash" in text:
                sys.stderr.write("stand-in agent crashed\n")
                sys.stderr.flush()
                sys.exit(3)
            if "approve" in text:
                pending = {"id": request_id, "permission": "permission-1"}
                send(
                    {
                        "jsonrpc": "2.0",
                        "id": "permission-1",
                        "method": "session/request_permission",
                        "params": {
                            "sessionId": SESSION,
                            "toolCall": {
                                "toolCallId": "call-1",
                                "title": "Run the tests",
                                "rawInput": {"command": ["cargo", "test"]},
                            },
                            "options": [
                                # STAND_IN_ALLOW_ALWAYS offers only a lasting allow, as some
                                # executors do.
                                {
                                    "optionId": "always",
                                    "name": "Always allow",
                                    "kind": "allow_always",
                                }
                                if os.environ.get("STAND_IN_ALLOW_ALWAYS")
                                else {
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
            elif "wait" in text:
                pending = {"id": request_id, "waiting": True}
            else:
                send(
                    {
                        "jsonrpc": "2.0",
                        "id": request_id,
                        "result": {"stopReason": "end_turn"},
                    }
                )
        elif method == "session/cancel":
            if native_running:
                native_running = False
                thread_status("idle")
            if pending and pending.get("permission"):
                pending["cancelled"] = True
            if pending and pending.get("waiting"):
                send(
                    {
                        "jsonrpc": "2.0",
                        "id": pending["id"],
                        "result": {"stopReason": "cancelled"},
                    }
                )
                pending = None
        elif method == "session/set_mode":
            send({"jsonrpc": "2.0", "id": request_id, "result": {}})
        elif method == "session/set_config_option":
            log(f"option {params.get('configId')}={params.get('value')}")
            for option in CONFIG_OPTIONS:
                if option["id"] == params.get("configId"):
                    option["currentValue"] = params.get("value")
            send(
                {
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "result": {"configOptions": CONFIG_OPTIONS},
                }
            )
        elif method == "_session/steering":
            text = prompt_text(params)
            log(f"steer {text}")
            if os.environ.get("STAND_IN_STEERING_FAILED"):
                send(
                    {
                        "jsonrpc": "2.0",
                        "id": request_id,
                        "result": {"outcome": "failed"},
                    }
                )
                continue
            if os.environ.get("STAND_IN_STEERING_NEW_TURN"):
                # Deliver an old turn's end and its successor in one read, as a pipe can.
                BATCH = []
                if pending:
                    send(
                        {
                            "jsonrpc": "2.0",
                            "id": pending["id"],
                            "result": {"stopReason": "end_turn"},
                        }
                    )
                    pending = None
                thread_status("idle")
                thread_status("active")
                native_running = True
                update(f"Steered: {text}")
                if "approve" in text:
                    pending = {"permission": "native-permission", "native": True}
                    native_permission()
                outcome = "startedNewTurn"
            elif pending and pending.get("waiting"):
                update(f"Steered: {text}")
                send(
                    {
                        "jsonrpc": "2.0",
                        "id": pending["id"],
                        "result": {"stopReason": "end_turn"},
                    }
                )
                pending = None
                outcome = "injected"
            else:
                outcome = "startedNewTurn"
            send({"jsonrpc": "2.0", "id": request_id, "result": {"outcome": outcome}})
            if BATCH is not None:
                sys.stdout.write("\n".join(BATCH) + "\n")
                sys.stdout.flush()
                BATCH = None
        elif method == "_session/goal":
            log(f"goal {params.get('action')} {params.get('objective')}")
            if "tokenBudget" in params:
                log(f"goal budget {json.dumps(params['tokenBudget'])}")
            if params.get("action") == "pause" and os.environ.get(
                "STAND_IN_GOAL_OBJECTIVE"
            ):
                send(
                    {
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": SESSION,
                            "update": {
                                "sessionUpdate": "session_info_update",
                                "_meta": {
                                    "goal": {
                                        "objective": os.environ[
                                            "STAND_IN_GOAL_OBJECTIVE"
                                        ],
                                        "status": "paused",
                                    }
                                },
                            },
                        },
                    }
                )
            if params.get("action") == "set":
                native_running = True
                thread_status("active")
                if "approve" in params.get("objective", ""):
                    pending = {"permission": "native-permission", "native": True}
                    native_permission()
            send(
                {
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "result": {
                        "goal": {
                            "objective": params.get("objective"),
                            "status": "active",
                        },
                    },
                }
            )
            if params.get("objective", "").startswith("Finish"):
                update("Goal done")
                thread_status("idle")
            if params.get("action") == "set":
                goal_reports()
        elif method == "_session/pause" and os.environ.get("STAND_IN_PAUSE"):
            log(f"pause {params.get('action')}")
            send({"jsonrpc": "2.0", "id": request_id, "result": {}})
            if params.get("action") == "resume":
                look()
        elif request_id is not None:
            send(
                {
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "error": {"code": -32601, "message": f"unknown method {method}"},
                }
            )


main()
