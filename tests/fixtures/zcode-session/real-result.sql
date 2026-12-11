-- The real result of call_k1 lands: it succeeded, and the row keeps the
-- error type of the synthetic result.
UPDATE tool_usage SET status = 'completed', completed_at = 1797000091400, duration_ms = 200, time_to_first_output_ms = 200 WHERE tool_call_id = 'call_k1';
