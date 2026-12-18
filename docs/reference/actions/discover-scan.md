# discover.scan

Probe Docker/Podman sockets, Proxmox and host AppStore paths and resolve entities against plugins (unmapped entities are warned, never dropped).

## CLI

```sh
bms discover [--json]
```

## Web view

`POST /api/v1/actions/discover.scan`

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
  "host_id": "nas",
  "entities": [],
  "apps": [
    {"app_id": "demo", "entity": null, "plugin": {"id": "postgres", "name": "PostgreSQL"}, "include_paths": ["/srv/demo"], "exclude_paths": []}
  ],
  "unmapped": []
}
```
