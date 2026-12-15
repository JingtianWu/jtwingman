"""Exercise the assembled macOS backend and its bundled execution helpers."""

import json
import subprocess
import select
import time
from pathlib import Path

import pytest
from app_server_harness import (
    MockResponsesServer,
    ev_completed,
    ev_response_created,
    sse,
)

from fixtures import SmokePackage


@pytest.mark.parametrize(
    ("arguments", "expected"),
    [
        pytest.param(("--help",), "Usage:", id="help"),
        pytest.param(("--version",), None, id="version"),
    ],
)
def test_backend_public_commands(
    package: SmokePackage,
    arguments: tuple[str, ...],
    expected: str | None,
) -> None:
    """Packaged backend exposes help and version."""
    output = package.run(*arguments).stdout
    assert expected in output if expected is not None else output.strip()


def test_app_server_runs_packaged_code_mode(
    package: SmokePackage,
    responses_server: MockResponsesServer,
) -> None:
    """The installed app-server runs its packaged ripgrep through Code Mode."""
    command = "command -v rg && rg --version"
    exec_arguments = {"cmd": command, "login": False, "yield_time_ms": 10_000}
    responses_server.enqueue_sse(
        sse(
            [
                ev_response_created("code-mode"),
                {
                    "type": "response.output_item.done",
                    "item": {
                        "type": "custom_tool_call",
                        "call_id": "package-smoke",
                        "name": "exec",
                        "input": (
                            "text(JSON.stringify(await tools.exec_command("
                            f"{json.dumps(exec_arguments)})))"
                        ),
                    },
                },
                ev_completed("code-mode"),
            ]
        )
    )
    responses_server.enqueue_assistant_message("Done", response_id="code-mode-done")
    with (
        (package.directory / "app-server.stderr").open("wb") as stderr,
        subprocess.Popen(
            [str(package.app_server)],
            cwd=package.directory,
            env=package.environment,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=stderr,
            bufsize=0,
        ) as process,
    ):

        def send(payload: dict) -> None:
            process.stdin.write((json.dumps(payload) + "\n").encode())

        def receive_until(predicate):
            deadline = time.monotonic() + 45
            while True:
                assert select.select(
                    [process.stdout], [], [], max(0, deadline - time.monotonic())
                )[0], "app-server response timed out"
                line = process.stdout.readline()
                assert line, "app-server closed before completion"
                message = json.loads(line)
                assert "error" not in message, message
                if predicate(message):
                    return message

        send(
            {
                "id": 1,
                "method": "initialize",
                "params": {
                    "clientInfo": {"name": "package-smoke", "version": "0.0.0"},
                    "capabilities": {"experimentalApi": True},
                },
            }
        )
        receive_until(lambda message: message.get("id") == 1)
        send({"method": "initialized"})
        send(
            {
                "id": 2,
                "method": "thread/start",
                "params": {
                    "ephemeral": True,
                    "cwd": str(package.directory),
                    "approvalPolicy": "never",
                    "sandbox": "workspace-write",
                },
            }
        )
        thread = receive_until(lambda message: message.get("id") == 2)["result"][
            "thread"
        ]
        send(
            {
                "id": 3,
                "method": "turn/start",
                "params": {
                    "threadId": thread["id"],
                    "input": [{"type": "text", "text": "run package smoke"}],
                },
            }
        )
        completed = receive_until(
            lambda message: message.get("method") == "turn/completed"
        )
        assert completed["params"]["turn"]["status"] == "completed", completed
        process.stdin.close()
        assert process.wait(timeout=45) == 0
    output = next(
        item
        for request in responses_server.requests()
        for item in request.input()
        if item.get("type") == "custom_tool_call_output"
        and item.get("call_id") == "package-smoke"
    )["output"]
    if not isinstance(output, str):
        output = next(
            item["text"] for item in output if item.get("text", "").startswith("{")
        )
    execution = json.loads(output)
    execution_output = execution["output"]
    assert execution["exit_code"] == 0, execution_output
    assert "ripgrep" in execution_output, execution_output

    # Each entrypoint must execute the ripgrep bundled in its own package.
    reported_ripgrep_path = Path(execution_output.splitlines()[0].strip())
    assert reported_ripgrep_path.is_relative_to(package.app_server_root), (
        execution_output
    )


def _code_mode_host_symbol_address(
    package: SmokePackage,
    symbols: Path,
    *arguments: str,
) -> str:
    symbol_output = subprocess.run(
        ["nm", *arguments, str(symbols)],
        cwd=package.directory,
        env=package.environment,
        capture_output=True,
        text=True,
        check=True,
        timeout=45,
    ).stdout
    return next(
        parts[0]
        for line in symbol_output.splitlines()
        if len(parts := line.split()) == 3
        and parts[1].lower() == "t"
        and "codex_code_mode_host" in parts[2]
    )


def test_macos_debug_symbols_resolve_packaged_code(
    package: SmokePackage,
    code_mode_host_debug_symbols: Path,
) -> None:
    """macOS host symbols resolve a packaged function."""
    address = _code_mode_host_symbol_address(package, code_mode_host_debug_symbols)
    resolved = subprocess.run(
        ["atos", "-o", str(code_mode_host_debug_symbols), f"0x{address}"],
        cwd=package.directory,
        env=package.environment,
        capture_output=True,
        text=True,
        check=True,
        timeout=45,
    ).stdout
    assert "codex_code_mode_host" in resolved, resolved
