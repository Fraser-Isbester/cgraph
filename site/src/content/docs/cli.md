---
title: Command reference
description: Every command, option and exit code.
---

| Command | Does |
| --- | --- |
| `cgraph index [PATHS]` | Bring the index up to date. `--trunk`, `--name`, `--rebuild`, `--verify` |
| `cgraph hot [FILTER]` | Rank code by recent activity. `--view`, `--level`, `--half-life`, `--as-of`, `-n` |
| `cgraph status` | Summarise everything |
| `cgraph show SYMBOL` | Everything about one symbol, file or directory |
| `cgraph graph SYMBOL` | What a change could affect. `--uses`, `--depth`, `--format tree\|dot\|mermaid` |
| `cgraph contention` | Branches changing the same code |
| `cgraph flow` | Throughput and cycle time |
| `cgraph reverts` | Work that was undone |
| `cgraph coupling` | Files that change together. `--hidden` for pairs with no visible link |
| `cgraph verify` | Check the index. `--quick` skips the rebuild |
| `cgraph serve` | The web interface. `--host`, `--port`, `--allow-host`, `--no-watch` |
| `cgraph export DIR` | The web interface as static files |
| `cgraph mcp` | Answer a coding agent |

`cgraph <command> --help` has the details.

## Options for every command

- `--db <FILE|URL>` or `CGRAPH_DB`: which index to use. The default is inside `.git`.
- `-C, --repo <DIR>`: act as if started there. Relative paths, `--db` included, are read from there.
- `--json`: one JSON document on standard output. Fields may be added in minor versions and are
  not renamed or removed.
- `--frozen`: do not catch up with git first.

## Views

| `--view` | Ranks by |
| --- | --- |
| `dev` | activity on every branch, trunk included (default) |
| `ci` | activity that has reached trunk |
| `delta` | activity that has not |
| `risk` | activity on every branch, times log₂(1 + direct users). Symbols only |

## Exit codes

| Code | Means |
| --- | --- |
| 0 | It worked |
| 1 | A check failed: `verify` or `index --verify` found a difference |
| 2 | It could not run: bad arguments, no repository, an ambiguous name |
