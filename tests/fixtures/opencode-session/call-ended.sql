-- The call the settled message of seq 70 held ended: a later import of the
-- same range publishes it.
UPDATE session_part SET time_updated = 1797000008200, data = '{"type":"tool","id":"call_fix_tool_pending2","name":"glob","executed":false,"state":{"status":"completed","input":{"pattern":"PLANTED-opencode-fixture:tool.state.input"},"output":"PLANTED-opencode-fixture:tool.state.output"},"time":{"created":1797000008050,"completed":1797000008200}}' WHERE message_id = 'msg_fix_settled_running' AND call_id = 'call_fix_tool_pending2';
