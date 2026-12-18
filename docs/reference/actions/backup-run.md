# backup.run

Discover/resolve apps, run pre_backup hooks, stage paths, push a snapshot to the target and run post_backup hooks.

## CLI

```sh
bms backup [app...] [--target <name>] [--dry-run]
```

## Web view

`POST /api/v1/actions/backup.run`

Body/query parameters are JSON matching the CLI flags (`dry_run`, `target`, `apps`, `app`, `snapshot`, `yes`, `skip_verify`, `path`, `out`).

## Hook phases triggered

- `pre_backup`
- `post_backup`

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
  "host_id": "nas",
  "target": "local",
  "target_kind": "rsync",
  "snapshot_id": "2026-01-01T00-00-00Z_01ARZ3NDEKTSV4RRFFQ69G5FAV",
  "snapshot_path": "/srv/backups/nas/2026-01-01T00-00-00Z_01ARZ3NDEKTSV4RRFFQ69G5FAV",
  "apps": [
    {
      "app_id": "postgres-db",
      "plugin": "postgres",
      "entity": null,
      "include_paths": ["/var/lib/postgresql"],
      "exclude_paths": ["/var/lib/postgresql/data/pg_wal"],
      "pre_backup": ["preset:pg_dump[database=postgres,user=postgres]"],
      "post_backup": [],
      "restore_command": ["sh", "-c", "echo \"postgres: database rehydrated via post_restore hook\""]
    }
  ],
  "unmapped": []
}
```
