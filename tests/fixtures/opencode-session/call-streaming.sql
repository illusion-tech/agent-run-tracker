-- The engine is still receiving the arguments of two calls, one of the
-- message in flight and one of a settled message: `streaming` is the state it
-- creates a call in, with the raw arguments as text.
UPDATE session_part SET data = json_set(data, '$.state', json('{"status":"streaming","input":"PLANTED-opencode-fixture:tool.state.input"}')) WHERE call_id IN ('call_fix_tool_running', 'call_fix_tool_pending2');
