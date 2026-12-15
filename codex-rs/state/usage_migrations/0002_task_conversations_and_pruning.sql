ALTER TABLE usage_calls ADD COLUMN conversation_id TEXT;
CREATE INDEX usage_calls_conversation_idx ON usage_calls(conversation_id);

ALTER TABLE usage_tool_calls ADD COLUMN conversation_id TEXT;
CREATE INDEX usage_tool_calls_conversation_idx ON usage_tool_calls(conversation_id);

CREATE TABLE usage_meta (
    key TEXT PRIMARY KEY,
    value INTEGER NOT NULL
);
