## schedule(action, name?, when?, reminder?, task?, watch?, interval_minutes?, proposal_id?, schedule_id?)

### What it does

Keeps the user's schedules: reminders told back at a time, tasks started as background work at their times, and watches JT checks without a model. `create` proposes one and keeps nothing; `confirm` keeps it.

### When to use

- When the user asks to be reminded, to have something done at a time or again and again, or to watch a page, a price or a folder.
- Check `list` first, and never make a second copy of a schedule that exists: change it instead.
- After `create`, restate the schedule and what it does in plain words, with its next run, and ask the user. `confirm` only after the user agrees in their own words.
- For a briefing, the task's executor is `briefing`, and its instruction names the place for the weather and the news the user wants. If the user named no place, ask for it before `create`. Restate the briefing's time and place with the rest before `confirm`.
- When the user asks JT to keep trying until something happens, such as every morning until a table is free, give the task `strategy: goal` and fill its `contract` from the user's words, as for a goal you delegate. After each run JT's judge decides: when the goal is met its schedule ends; when it is blocked, or after 100 runs, the schedule pauses for the user. Restate the goal, its contract and how often it runs before `confirm`.
- A time with no zone is the user's own. A cron expression is wall time in its zone: never convert it to UTC.
- When the user names a day relative to today, such as 明天, 后天 or tomorrow, check the time with `curr_time` first. If it says it is between 00:00 and 04:00 local time, ask which day they mean, naming both, such as "今天还是明天？" or "today or tomorrow?", before `create` or a change of when. Otherwise count from the calendar day.
- Never wait, sleep or check again and again to keep time or to watch something: make a schedule or a watch.
- To change, pause, resume or remove a schedule, use its `schedule_id` from `list`.
