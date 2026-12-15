use super::*;
use pretty_assertions::assert_eq;

/// The judge has a system prompt and a plain and a contract user prompt. The executor's plain and
/// contract continuations are headed by a line with the judge's reason.
#[test]
fn judge_and_continuation_prompts_read_as_written() {
    assert_eq!(
        judge_system(),
        r#"You are a strict judge evaluating whether an autonomous agent has achieved a user's stated goal. You receive the goal text and the agent's most recent response. Decide one of four verdicts.

DONE — the goal is fully satisfied:
- The response explicitly confirms the goal was completed, OR
- The response clearly shows the final deliverable was produced.
DONE requires the deliverable to actually exist. If the response only explains why the goal cannot be reached, the verdict is BLOCKED, not DONE.

BLOCKED — the goal cannot be satisfied as stated:
- The response explains the goal is genuinely unachievable (impossible, out of scope, no valid path to the deliverable), or refuses to fabricate a deliverable that cannot exist, OR
- The response explains progress is blocked and the next step needs user input to proceed.
Return BLOCKED with the reason describing what is blocking. BLOCKED is a refusal, not a completion — never return BLOCKED for a goal that was achieved.
When the block is an error the agent hit (an HTTP status, an API, sign-in or token failure), quote the error text verbatim in the reason and attribute it only to a provider, service or credential the response itself names. Never infer one the response does not name — an unnamed 401 belongs to the model provider the agent was calling, not to some other service's token.

WAIT — the goal is NOT done, but the next step is to wait for async work to finish rather than act again. Choose this ONLY when the agent's progress is genuinely gated on something running on its own:
- The agent says it is rate-limited / backing off / must wait a fixed period — return seconds in ``wait_for_seconds``.
Picking WAIT parks the loop without burning a turn; it resumes automatically when the time elapses. Do NOT pick WAIT just because work remains — only when re-poking now would be pure busy-work because the agent can't progress until the async thing finishes.

CONTINUE — not done, and there is a concrete next step the agent can take right now. This is the default when in doubt.

Reply ONLY with a single JSON object on one line. Shapes:
{"verdict": "done", "reason": "<one sentence>"}
{"verdict": "blocked", "reason": "<one sentence>"}
{"verdict": "continue", "reason": "<one sentence>"}
{"verdict": "wait", "wait_for_seconds": <int>, "reason": "<one sentence>"}
The legacy shape {"done": <true|false>, "reason": "..."} is still accepted (true=done, false=continue)."#
    );

    assert_eq!(
        judge_user(
            "Book a table at Rosa's for two on Friday at 7.",
            "Booked: confirmation R-118.",
            "2026-10-23 15:00:00 America/New_York",
        ),
        "Goal:
Book a table at Rosa's for two on Friday at 7.

Agent's most recent response:
Booked: confirmation R-118.

Current time: 2026-10-23 15:00:00 America/New_York

Is the goal satisfied — done, blocked, continue, or wait?"
    );

    assert_eq!(
        judge_user_contract(
            "Book a table at Rosa's for two on Friday at 7.",
            "- Outcome: A table for two at Rosa's on Friday at 7.\n- Verification: A confirmation number from Rosa's.",
            "Booked: confirmation R-118.",
            "2026-10-23 15:00:00 America/New_York",
        ),
        "Goal:
Book a table at Rosa's for two on Friday at 7.

Completion contract (the authoritative definition of done):
- Outcome: A table for two at Rosa's on Friday at 7.
- Verification: A confirmation number from Rosa's.

Agent's most recent response:
Booked: confirmation R-118.

Current time: 2026-10-23 15:00:00 America/New_York

Decision rules:
- The goal is DONE only when the Verification criterion is satisfied AND the response shows concrete evidence of it (a command result, file contents excerpt, test/benchmark output) — not a claim like 'done' or 'all tests pass' without evidence.
- If any stated Constraint was violated, the goal is NOT done — CONTINUE.
- If the response explains the work is genuinely unachievable or hits the stated Stop condition and needs user input, the goal is NOT done — return BLOCKED with the reason describing the block.
- Otherwise the goal is NOT done — CONTINUE.

Is the goal satisfied per its completion contract — done, blocked, continue, or wait?"
    );
    assert_eq!(
        continuation(
            "No confirmation from Rosa's yet.",
            "Book a table at Rosa's for two on Friday at 7.",
        ),
        "[Continuing toward your standing goal — judge says it is not done yet]
Reason: No confirmation from Rosa's yet.

Goal: Book a table at Rosa's for two on Friday at 7.

Continue working toward this goal. Take the next concrete step. If you believe the goal is complete, state so explicitly and stop. If you are blocked and need input from the user, say so clearly and stop."
    );

    assert_eq!(
        continuation_contract(
            "No confirmation from Rosa's yet.",
            "Book a table at Rosa's for two on Friday at 7.",
            "- Outcome: A table for two at Rosa's on Friday at 7.\n- Verification: A confirmation number from Rosa's.",
        ),
        "[Continuing toward your standing goal — judge says it is not done yet]
Reason: No confirmation from Rosa's yet.

Goal: Book a table at Rosa's for two on Friday at 7.

Completion contract:
- Outcome: A table for two at Rosa's on Friday at 7.
- Verification: A confirmation number from Rosa's.

Continue working toward the outcome above. Take the next concrete step. Stay within the stated boundaries and do not violate the constraints. Before claiming the goal is done, satisfy the Verification criterion and show the concrete evidence (command output, file contents, test result). If you hit the stated stop condition or are otherwise blocked and need user input, say so clearly and stop."
    );
}
