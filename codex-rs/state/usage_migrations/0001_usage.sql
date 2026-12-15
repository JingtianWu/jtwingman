CREATE TABLE usage_calls (
    id INTEGER PRIMARY KEY,
    occurred_at_ms INTEGER NOT NULL,
    thread_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('conversation', 'voice', 'task')),
    agent TEXT,
    delegation_id TEXT,
    schedule_id TEXT,
    auxiliary_task TEXT,
    provider TEXT NOT NULL,
    api TEXT NOT NULL,
    model TEXT NOT NULL,
    billing_base_url TEXT,
    billing_mode TEXT,
    input_tokens INTEGER NOT NULL DEFAULT 0,
    cache_read_tokens INTEGER NOT NULL DEFAULT 0,
    cache_write_tokens INTEGER NOT NULL DEFAULT 0,
    output_tokens INTEGER NOT NULL DEFAULT 0,
    reasoning_tokens INTEGER NOT NULL DEFAULT 0,
    input_audio_tokens INTEGER NOT NULL DEFAULT 0,
    output_audio_tokens INTEGER NOT NULL DEFAULT 0,
    estimated_cost_nanos INTEGER,
    cost_status TEXT NOT NULL,
    cost_source TEXT NOT NULL,
    pricing_version TEXT
);

CREATE INDEX usage_calls_occurred_at_idx ON usage_calls(occurred_at_ms);
CREATE INDEX usage_calls_thread_idx ON usage_calls(thread_id);

CREATE TABLE usage_tool_calls (
    id INTEGER PRIMARY KEY,
    occurred_at_ms INTEGER NOT NULL,
    thread_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('conversation', 'voice', 'task')),
    agent TEXT,
    schedule_id TEXT,
    name TEXT NOT NULL
);

CREATE INDEX usage_tool_calls_occurred_at_idx ON usage_tool_calls(occurred_at_ms);
CREATE INDEX usage_tool_calls_thread_idx ON usage_tool_calls(thread_id);
