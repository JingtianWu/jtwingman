Goal:
{{ goal }}

Completion contract (the authoritative definition of done):
{{ contract_block }}

Agent's most recent response:
{{ response }}

Current time: {{ current_time }}

Decision rules:
- The goal is DONE only when the Verification criterion is satisfied AND the response shows concrete evidence of it (a command result, file contents excerpt, test/benchmark output) — not a claim like 'done' or 'all tests pass' without evidence.
- If any stated Constraint was violated, the goal is NOT done — CONTINUE.
- If the response explains the work is genuinely unachievable or hits the stated Stop condition and needs user input, the goal is NOT done — return BLOCKED with the reason describing the block.
- Otherwise the goal is NOT done — CONTINUE.

Is the goal satisfied per its completion contract — done, blocked, continue, or wait?
