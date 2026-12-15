"""A stand-in for JT's browser service's MCP server: its one `browser` tool, answered at once.

Each call is appended to the file named by STAND_IN_BROWSER_LOG, so a test can tell which
calls reached the browser. `open` opens tab `t-<n>`. STAND_IN_PAGE_TEXT, when set, is what a
page's snapshot shows.
"""

import json
import os
import sys

TOOLS = [
    {
        "name": "browser",
        "description": "Control the browser.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "action": {"type": "string"},
                "profile": {"type": "string"},
                "targetId": {"type": "string"},
                "url": {"type": "string"},
            },
            "required": ["action"],
        },
    },
]

opened = 0


def answer(arguments):
    global opened
    action = arguments.get("action")
    if action == "open":
        opened += 1
        tab = f"t-{opened}"
        return {
            "targetId": tab,
            "suggestedTargetId": arguments.get("label", tab),
            **({"label": arguments["label"]} if "label" in arguments else {}),
            "url": arguments.get("url", ""),
        }
    if action == "snapshot":
        return {
            "targetId": arguments.get("targetId"),
            "snapshot": os.environ.get(
                "STAND_IN_PAGE_TEXT", '- heading "Opening hours"'
            ),
        }
    return {"ok": True}


for line in sys.stdin:
    message = json.loads(line)
    request_id = message.get("id")
    if request_id is None:
        continue
    method = message.get("method")
    params = message.get("params") or {}
    if method == "initialize":
        result = {
            "protocolVersion": params.get("protocolVersion", "2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "jt-browser", "version": "1.0.0"},
        }
    elif method == "tools/list":
        result = {"tools": TOOLS}
    elif method == "tools/call":
        arguments = params.get("arguments") or {}
        path = os.environ.get("STAND_IN_BROWSER_LOG")
        if path:
            with open(path, "a") as log:
                log.write(json.dumps(arguments) + "\n")
        payload = answer(arguments)
        if arguments.get("action") == "open":
            # Match the service: page data is wrapped; tab identity is structured.
            result = {
                "content": [
                    {"type": "text", "text": "Source: Browser\n" + json.dumps(payload)}
                ],
                "structuredContent": {
                    key: payload[key]
                    for key in ("targetId", "suggestedTargetId", "tabId", "label")
                    if key in payload
                },
                "isError": False,
            }
        else:
            result = {
                "content": [{"type": "text", "text": json.dumps(payload)}],
                "isError": False,
            }
    elif method == "ping":
        result = {}
    else:
        sys.stdout.write(
            json.dumps(
                {
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "error": {"code": -32601, "message": method},
                }
            )
            + "\n"
        )
        sys.stdout.flush()
        continue
    sys.stdout.write(
        json.dumps({"jsonrpc": "2.0", "id": request_id, "result": result}) + "\n"
    )
    sys.stdout.flush()
