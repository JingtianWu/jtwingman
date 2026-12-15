"""A stand-in for cua-driver's MCP server: a few of its tools, answered at once.

Each call is appended to the file named by STAND_IN_DRIVER_LOG, so a test can tell which
calls reached the driver. `click` waits `sleep_ms` first, for tests of a call that times out.
`get_window_state` answers with a screenshot, and `run_steps` reports whether it observed.
`check_permissions` reports both grants given, or neither when STAND_IN_DRIVER_GRANTS is
`none`. A comma-separated sequence changes the grants on each check, repeating the last.
When STAND_IN_DRIVER_JOURNALS names a folder, each logged call also keeps the task journals
(`*.jsonl`) in it as they were when the call arrived. When STAND_IN_DRIVER_PIDS names a file,
each call appends the pid of the driver process that answered it. STAND_IN_WINDOW_TEXT, when
set, is what the window shows. When STAND_IN_DRIVER_EXIT_ON names a tool, a call of it is
logged, waits its `sleep_ms`, and then the driver exits without answering, as it does when
JT.app goes. When STAND_IN_DRIVER_LOCKED_ON names a tool, a call of it is logged and refused as
cua-driver refuses input while the Mac is locked (`screen_locked`), with nothing sent.
STAND_IN_DRIVER_APPS and STAND_IN_DRIVER_WINDOWS, when set, are the JSON lists `list_apps` and
`list_windows` answer with.
"""

import json
import os
import sys
import time

INSTRUCTIONS = "STAND-IN DRIVER INSTRUCTIONS: use run_script for everything."

# A 1x1 PNG.
SCREENSHOT = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg=="

TOOLS = [
    {
        "name": "list_apps",
        "description": "Installed and running apps.",
        "inputSchema": {"type": "object", "properties": {}},
        "annotations": {"readOnlyHint": True, "destructiveHint": False},
    },
    {
        "name": "launch_app",
        "description": "Launch an app by name or bundle id.",
        "inputSchema": {
            "type": "object",
            "properties": {"name": {"type": "string"}, "bundle_id": {"type": "string"}},
        },
        "annotations": {"readOnlyHint": False, "destructiveHint": False},
    },
    {
        "name": "check_permissions",
        "description": "The macOS grants the driver has.",
        "inputSchema": {
            "type": "object",
            "properties": {"prompt": {"type": "boolean"}},
        },
        "annotations": {"readOnlyHint": True, "destructiveHint": False},
    },
    {
        "name": "run_steps",
        "description": "Run actions and optionally observe the window.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "steps": {"type": "array", "items": {"type": "object"}},
                "observe": {},
                "foreground_fallback": {"type": "boolean"},
            },
        },
        "annotations": {"readOnlyHint": False, "destructiveHint": False},
    },
    {
        "name": "get_window_state",
        "description": "The target window's state.",
        "inputSchema": {"type": "object", "properties": {"pid": {"type": "integer"}}},
        "annotations": {"readOnlyHint": True, "destructiveHint": False},
    },
    {
        "name": "click",
        "description": "Click an element.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "element_token": {"type": "string"},
                "sleep_ms": {"type": "integer"},
            },
        },
        "annotations": {"readOnlyHint": False, "destructiveHint": False},
    },
    {
        "name": "type_text",
        "description": "Type text.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "text": {"type": "string"},
                "delivery_mode": {"type": "string"},
            },
            "required": ["text"],
        },
        "annotations": {"readOnlyHint": False, "destructiveHint": False},
    },
    {
        "name": "hotkey",
        "description": "Press a key combination.",
        "inputSchema": {
            "type": "object",
            "properties": {"keys": {"type": "array", "items": {"type": "string"}}},
            "required": ["keys"],
        },
        "annotations": {"readOnlyHint": False, "destructiveHint": False},
    },
]

WINDOWS = os.environ.get("STAND_IN_DRIVER_WINDOWS")
if WINDOWS:
    TOOLS.append(
        {
            "name": "list_windows",
            "description": "Open windows.",
            "inputSchema": {"type": "object", "properties": {}},
            "annotations": {"readOnlyHint": True, "destructiveHint": False},
        }
    )

ANSWERS = {
    "get_window_state": "Notes: the note 'Shopping list' is open.",
    "click": "Clicked.",
    "type_text": "Typed.",
    "hotkey": "Pressed.",
}
ANSWERS["get_window_state"] = os.environ.get(
    "STAND_IN_WINDOW_TEXT", ANSWERS["get_window_state"]
)

# cua-driver's reason for refusing input while the Mac is locked.
SCREEN_LOCKED_REASON = (
    "window 1 cannot receive input: the screen is locked or showing the screen saver, which "
    "also happens when the screen saver starts or the display sleeps with no password "
    "required. While it lasts, macOS hides every app's windows from accessibility and sends "
    "input to the lock screen, so Cua Driver refuses instead of acting; screenshots still "
    "work. Wake and unlock the Mac, then retry."
)


def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def journals():
    folder = os.environ.get("STAND_IN_DRIVER_JOURNALS")
    if not folder or not os.path.isdir(folder):
        return {}
    kept = {}
    for name in sorted(os.listdir(folder)):
        if name.endswith(".jsonl"):
            with open(os.path.join(folder, name)) as journal:
                kept[name] = journal.read()
    return kept


def log_call(name, arguments):
    path = os.environ.get("STAND_IN_DRIVER_LOG")
    if path:
        call = {"tool": name, "arguments": arguments}
        if os.environ.get("STAND_IN_DRIVER_JOURNALS"):
            call["journals"] = journals()
        with open(path, "a") as log:
            log.write(json.dumps(call) + "\n")
    pids = os.environ.get("STAND_IN_DRIVER_PIDS")
    if pids:
        with open(pids, "a") as log:
            log.write(f"{os.getpid()}\n")


grants = os.environ.get("STAND_IN_DRIVER_GRANTS", "all").split(",")

for line in sys.stdin:
    message = json.loads(line)
    method = message.get("method")
    request_id = message.get("id")
    if request_id is None:
        continue
    params = message.get("params") or {}
    if method == "initialize":
        result = {
            "protocolVersion": params.get("protocolVersion", "2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "cua-driver", "version": "0.76.3"},
            "instructions": INSTRUCTIONS,
        }
    elif method == "tools/list":
        result = {"tools": TOOLS}
    elif method == "tools/call":
        name = params.get("name")
        arguments = params.get("arguments") or {}
        log_call(name, arguments)
        time.sleep(arguments.get("sleep_ms", 0) / 1000)
        if name == os.environ.get("STAND_IN_DRIVER_EXIT_ON"):
            sys.exit(1)
        if name == os.environ.get("STAND_IN_DRIVER_LOCKED_ON"):
            result = {
                "content": [
                    {
                        "type": "text",
                        "text": f"Background input refused (screen_locked): {SCREEN_LOCKED_REASON}",
                    }
                ],
                "structuredContent": {
                    "code": "screen_locked",
                    "effect": "refused",
                    "pid": 10,
                    "window_id": 1,
                    "reason": SCREEN_LOCKED_REASON,
                },
                "isError": True,
            }
        elif name == "list_apps":
            result = {
                "content": [{"type": "text", "text": "Notes, Mail and Terminal."}],
                "structuredContent": {
                    "apps": json.loads(os.environ.get("STAND_IN_DRIVER_APPS", "null"))
                    or [
                        {"pid": 10, "name": "Notes", "bundle_id": "com.apple.Notes"},
                        {"pid": 20, "name": "Mail", "bundle_id": "com.apple.mail"},
                        {
                            "pid": 30,
                            "name": "Terminal",
                            "bundle_id": "com.apple.Terminal",
                        },
                    ]
                },
                "isError": False,
            }
        elif name == "list_windows" and WINDOWS:
            result = {
                "content": [{"type": "text", "text": "Windows."}],
                "structuredContent": {"windows": json.loads(WINDOWS)},
                "isError": False,
            }
        elif name == "check_permissions":
            granted = grants[0] != "none"
            if len(grants) > 1:
                grants.pop(0)
            result = {
                "content": [{"type": "text", "text": "Grants."}],
                "structuredContent": {
                    "accessibility": granted,
                    "screen_recording": granted,
                },
                "isError": False,
            }
        elif name == "get_window_state":
            result = {
                "content": [
                    {"type": "text", "text": ANSWERS[name]},
                    {"type": "image", "data": SCREENSHOT, "mimeType": "image/png"},
                ],
                "isError": False,
            }
        elif name == "run_steps":
            steps = arguments.get("steps", [])
            result = {
                "content": [{"type": "text", "text": f"Ran {len(steps)} steps."}],
                "isError": False,
            }
        else:
            result = {
                "content": [{"type": "text", "text": ANSWERS.get(name, "Done.")}],
                "isError": False,
            }
        if name == "run_steps" and not result["isError"]:
            structured = {"steps": [{"ok": True}]}
            observe = arguments.get("observe")
            for step in arguments.get("steps", [])[-1:]:
                if step.get("tool") == "get_window_state":
                    observe = step.get("args", {})
            if isinstance(observe, dict) or observe is True:
                ok = not isinstance(observe, dict) or observe.get("window_id") != 404
                structured["observation"] = {"tool": "get_window_state", "ok": ok}
                result["content"] = [
                    {
                        "type": "text",
                        "text": ANSWERS["get_window_state"]
                        if ok
                        else "observation: get_window_state ERROR: No window.",
                    }
                ]
            result["structuredContent"] = structured
    elif method == "ping":
        result = {}
    else:
        send(
            {
                "jsonrpc": "2.0",
                "id": request_id,
                "error": {"code": -32601, "message": method},
            }
        )
        continue
    send({"jsonrpc": "2.0", "id": request_id, "result": result})
