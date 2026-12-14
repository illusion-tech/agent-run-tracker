# ZCode session store

`art ingest zcode` reads a ZCode session store (`<data-dir>/db/db.sqlite`),
opened read-only. Select this Run by inclusive millisecond bounds on the
start of each turn. A turn that is still open publishes nothing until the
engine ends it, so the totals of the Run stay lower bounds.

For ZCode, the source is the session store itself: one SQLite database
that holds every session of the user, so keep the file private.
`--source-anchor` names the session to import and is required; only its
digest is published. Save the start time of the prompt that began this
Run's first and last turn. The bounds select whole turns by that start,
both inclusive, and a request with no turn is selected by its own start.
A turn that is still open is counted in `open_turns` and publishes nothing
until the engine ends it, so import the same range again later; add
`--finalize` to both commands only after the session has ended.

```sh
art --json ingest inspect zcode --file "$store" --source-anchor "$session" --since-ms "$start" --until-ms "$end"
```

Check `range.first_turn_at_ms` and `range.last_turn_at_ms` against the
verified turn starts. The engine evidence comes from the selected
session's `session.version`.

```sh
art --json ingest zcode --file "$store" --source-anchor "$session" --since-ms "$start" --until-ms "$end"
```
