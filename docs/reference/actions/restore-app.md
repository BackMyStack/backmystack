# restore.app

Verify snapshot checksums, run pre_restore hooks, copy app data back to host paths, run the plugin's optional restore command and post_restore hooks.

## CLI

```sh
bms restore <app> [--snapshot <id>] [--target <name>] [--yes] [--dry-run] [--skip-verify]
```

## Web view

`POST /api/v1/actions/restore.app`

Body/query parameters are JSON matching the CLI flags (`dry_run`, `target`, `apps`, `app`, `snapshot`, `yes`, `skip_verify`, `path`, `out`).

## Hook phases triggered

- `pre_restore`
- `restore`
- `post_restore`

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
  "run_id": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
  "app": "immich",
  "target": "local",
  "snapshot": {
    "id": "2026-01-01T00-00-00Z_01ARZ3NDEKTSV4RRFFQ69G5FAV",
    "run_id": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
    "host_id": "nas",
    "apps": ["immich"],
    "location": "/srv/backups/nas/2026-01-01T00-00-00Z_01ARZ3NDEKTSV4RRFFQ69G5FAV",
    "backend": "rsync"
  },
  "files": [
    {"source": "usr/src/app/upload/photo.jpg", "destination": "/usr/src/app/upload/photo.jpg", "action": "overwrite"}
  ],
  "pre_restore": [],
  "restore_command": ["sh", "-c", "echo \"immich: upload directory restored\""],
  "restore_command_context": "container",
  "post_restore": ["exec:container:sh -c echo \"immich: files restored\""],
  "verified_files": 1,
  "checksum_verified": true
}
```
