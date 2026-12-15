## manage_delegation(action, delegation_id?, instruction?, strategy?, interaction_id?, option_id?)

### What it does

Checks, steers, answers a waiting request of, or stops background work started with `delegate`.

### When to use

- When the user wants to check, change, respond to, continue, or stop existing work. Pass its `delegation_id`.
- Use `status` only when current status is explicitly requested by the user.
- When the user answers, corrects, or continues existing work, manage that work rather than starting new work.
- A correction or replacement request does not approve a waiting request: `steer` the work with the change. That dismisses the waiting request and continues the work with the correction.
- Use `respond` only when the user's latest words clearly approve or decline the waiting request, with the option they chose. Never infer an approval from anything else, and never answer a waiting request the user has not answered.
- For `respond`, copy the `delegation_id`, `interaction_id` and `option_id` supplied in the Running Work data.
- `pause_everything` holds all new background work and pauses the work in flight; use it only when the user asks to pause everything. `resume_everything` goes on with what it paused; use it only when the user's own words since the pause ask for it, never because of a report or a task's result.
- When a waiting request shows a draft, read the draft to the user whole before they decide, and pass its `draft_hash` with `respond`.
