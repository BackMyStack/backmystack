# plugin.lint

Validate plugin manifests (schema, slug, matchers, preset options, shell-hook warnings) and return errors + warnings.

## CLI

```sh
bms plugin lint [path]
```

## Web view

`POST /api/v1/actions/plugin.lint`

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
  "reports": [
    {"plugin": "postgres", "issues": []}
  ],
  "errors": 0,
  "warnings": 0
}
```
