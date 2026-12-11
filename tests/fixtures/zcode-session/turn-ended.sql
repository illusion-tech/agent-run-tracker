-- What the engine writes when turn_j ends: the total of the turn, the call
-- that was running, and the real result of the call a stream recovery had
-- given a synthetic result. The row keeps the old error type.
INSERT INTO turn_usage (session_id, turn_id, user_message_id, status, started_at, completed_at, model_request_count, tool_call_count, input_tokens, output_tokens, error_message) VALUES ('sess_fixture_0001', 'turn_j', 'PLANTED-zcode-fixture:turn_usage.user_message_id', 'completed', 1797000079960, 1797000081950, 1, 3, 70, 7, 'PLANTED-zcode-fixture:turn_usage.error_message');
UPDATE tool_usage SET status = 'completed', completed_at = 1797000081600, duration_ms = 500, time_to_first_output_ms = 500 WHERE tool_call_id = 'call_j2';
UPDATE tool_usage SET status = 'completed', completed_at = 1797000081900, duration_ms = 700, time_to_first_output_ms = 700 WHERE tool_call_id = 'call_j3';
