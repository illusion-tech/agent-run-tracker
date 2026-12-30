# Public record checks

[Architecture](../architecture.md)

Check sensitive fields before a record crosses the publication boundary.

## 4. Redaction Gate (`redaction.rs`)

`check_public_redaction` scans every Run record before it is appended.
`art validate <DATA_REPO>` scans the raw Run, PR and task records of the
selected root, and parses link records with unknown fields refused.
`art sync pr` and `art sync task` write their JSON without this scan: give them
only metadata that is safe to share, omit free-text notes, and review the
resulting diff locally.

The scan refuses:

1. **Private bills**: `cost_basis == billed_actual`.
2. **Forbidden keys**, in any case: `prompt`, `messages`, `content`, `stdout`,
   `stderr`, `command_line`, `shell_args`, `args`, `email`, `api_key`,
   `token_secret`, `authorization`, `cookie`.
3. **Local absolute paths** at the start of a string value: Windows drive
   paths, UNC paths, `/Users/`, `/home/`, `/root/`, `/var/`, `/tmp/` and
   `file://`.
4. **Secret patterns** anywhere in a string value: `sk-`, `ghp_`, `gho_`,
   `github_pat_`, `AKIA` and `-----BEGIN `. The scan recognizes no other
   credential format, so a bearer token without one of these patterns passes.
5. **Unknown fields**: every record type has a whitelist of public fields,
   nested objects included, and `raw_usage` holds only numbers and `null`.

Records of retired sources (section 6.7) are read against the whitelist they
were written under. It is the current one without `observed_usage` on request
records and with `model_id`, which must be a string there.
