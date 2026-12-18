# run.abort

Cancel an active run via its CancellationToken; the run ends with exit code 130.

## CLI

```sh
bms abort <run-id>
```

## Web view

`POST /api/v1/actions/run.abort`

Body/query parameters are JSON matching the CLI flags (`dry_run`, `target`, `apps`, `app`, `snapshot`, `yes`, `skip_verify`, `path`, `out`).

## Hook phases triggered

None.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | success |
| 1 | io error |
| 2 | config or plugin validation error |
| 3 | discovery error |
| 4 | pre-hook failed (run aborted before sync) |
| 5 | sync failed |
| 6 | post-hook failed (snapshot preserved) |
| 7 | checksum verification failed |
| 8 | plugin upgrade requires confirmation |
| 130 | run aborted |

## Sample dry-run render

```json
{"run_id": "01ARZ3NDEKTSV4RRFFQ69G5FAV", "aborted": true}
```
