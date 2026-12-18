# snapshots.list

List snapshots available on the resolved target (local layout scan or restic snapshots).

## CLI

```sh
bms snapshots list [--target <name>]
```

## Web view

`GET /api/v1/actions/snapshots.list`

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
{
  "target": "local",
  "snapshots": [
    {"id": "2026-01-01T00-00-00Z_01ARZ3NDEKTSV4RRFFQ69G5FAV", "run_id": "01ARZ3NDEKTSV4RRFFQ69G5FAV", "host_id": "nas", "apps": ["postgres"], "backend": "rsync", "location": "/srv/backups/nas/2026-01-01T00-00-00Z_01ARZ3NDEKTSV4RRFFQ69G5FAV"}
  ]
}
```
