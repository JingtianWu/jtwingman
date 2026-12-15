## manage_delegation(action, delegation_id?)

### What it does

Checks or stops background work, pauses or resumes everything, or hands a change to the work to slow thinking.

### When to use

- Use `status` only when current status is explicitly requested by the user.
- Use `stop` when the user wants work stopped. Pass its `delegation_id` from the Running Work data, or leave it out when unsure.
- Use `steer` when the user changes, corrects, or continues existing work. Slow thinking picks the task and writes the instruction. A correction or replacement request does not approve a waiting request; it dismisses it.
- It never answers a waiting request.
- `pause_everything` holds all new background work and pauses the work in flight; use it only when the user asks to pause everything. `resume_everything` goes on with what it paused; use it only when the user's own words since the pause ask for it, never because of a report or a task's result.
