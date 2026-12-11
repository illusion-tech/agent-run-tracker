-- The tables of a ZCode session store that the adapter reads, as the engine
-- writes them (migrations 0001, 0002 and 0010), cut to the columns the
-- fixture needs. `message` and `part` stand for every table the adapter
-- does not read.
CREATE TABLE schema_migration (
  id text primary key,
  checksum text not null,
  app_version text,
  time_applied integer not null
);

CREATE TABLE session (
  id text primary key,
  project_id text not null,
  parent_id text,
  slug text not null,
  directory text not null,
  title text not null,
  version text not null,
  time_created integer not null,
  time_updated integer not null
);

CREATE TABLE model_usage (
  id text primary key,
  logical_request_id text not null,
  attempt_index integer not null default 0,
  session_id text not null,
  turn_id text,
  trace_id text,
  span_id text,
  assistant_message_id text,
  query_source text not null,
  provider_id text not null,
  model_id text not null,
  variant text,
  status text not null check (status in ('running', 'completed', 'error', 'cancelled')),
  started_at integer not null,
  first_token_at integer,
  completed_at integer,
  duration_ms integer,
  input_tokens integer not null default 0,
  output_tokens integer not null default 0,
  reasoning_tokens integer not null default 0,
  cache_creation_input_tokens integer not null default 0,
  cache_read_input_tokens integer not null default 0,
  provider_total_tokens integer,
  computed_total_tokens integer not null default 0,
  retry_count integer not null default 0,
  finish_reason text,
  error_type text,
  error_code text,
  error_message text
);

CREATE TABLE tool_usage (
  id text primary key,
  session_id text not null,
  turn_id text,
  tool_call_id text not null,
  tool_name text not null,
  side_effect_scope text,
  status text not null check (status in ('running', 'completed', 'error', 'cancelled')),
  started_at integer not null,
  completed_at integer,
  duration_ms integer,
  time_to_first_output_ms integer,
  exit_code integer,
  output_bytes integer not null default 0,
  error_type text,
  error_code text,
  error_message text
);

CREATE TABLE turn_usage (
  session_id text not null,
  turn_id text not null,
  user_message_id text,
  status text not null check (status in ('running', 'completed', 'error', 'cancelled')),
  started_at integer not null,
  completed_at integer,
  model_request_count integer not null default 0,
  tool_call_count integer not null default 0,
  input_tokens integer not null default 0,
  output_tokens integer not null default 0,
  error_message text,
  primary key (session_id, turn_id)
);

CREATE TABLE message (id text primary key, session_id text not null, data text);

CREATE TABLE part (id text primary key, message_id text not null, data text);
