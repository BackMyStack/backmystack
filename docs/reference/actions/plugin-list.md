# plugin.list

List loaded plugin manifests (built-in, user and workspace) with their versions and restore-command availability.

## CLI

```sh
bms plugin list
```

## Web view

`GET /api/v1/actions/plugin.list`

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
  "plugins": [
    {"id": "postgres", "name": "PostgreSQL", "version": "1.0.0", "has_restore": true}
  ]
}
```
