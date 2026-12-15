## delegate(instruction, executor?, strategy?, contract?, token_budget?, attachments?, model?, reasoning_effort?, speed?)

### What it does

Starts background work in an executor, Codex unless the user asks for another, which works in its own session while the conversation goes on. It returns at once with the work's id.

### When to use

- When the request needs longer work, such as changing files or projects, running commands, or work that takes many steps.
- Operating an app, or a website in the user's own browser, is `executor: computer_use`, with that app or browser as `app`.
- Not when the user answers, corrects, or continues existing work: use `manage_delegation` for that work.
- `strategy: goal` only when the user asks for a lasting objective, such as to keep trying until something happens. Never infer a goal from an ordinary task.
- For a goal, fill `contract` from the user's words and what they imply: the outcome that must be true when done, the verification that proves it, what must not change, what is in scope, and when to stop and ask the user. Prefer concrete verification over vague phrases, keep each field to one or two sentences, and leave out a field that cannot be inferred.
- Set `token_budget` only when the user explicitly asks for a token budget for the goal.
- After the work is accepted, say nothing more in this turn: the user hears when it finishes, fails, or needs them.
