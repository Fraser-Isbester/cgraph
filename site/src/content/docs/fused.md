---
title: Multiple repositories
description: Index several repositories as one graph, share an index, and use cgraph in CI.
---

Name a shared index and give it several repositories:

```sh
export CGRAPH_DB=~/acme.db
cgraph index ~/src/api ~/src/billing ~/src/client
cgraph serve
```

From then on every command that uses this index covers all of them, and catches up with all of
them. `--db <file>` on a command does the same as `CGRAPH_DB`.

## Edges between repositories

An import becomes an edge into another repository when the names line up: the module path in
`go.mod`, the crate name in `Cargo.toml`, or the packages a Python project ships. The version you
have locked does not matter, because cgraph links against what is on the other repository's trunk
now. So the graph shows what a change will affect once the other repository upgrades.

A dependency that is not indexed appears as a package, with the versions your lockfiles pin. If it
is vendored, the vendored files are in git and are read like any others.

If two indexed repositories claim the same package name, each still sees its own, and everyone else
is linked to the package and to neither repository, because cgraph cannot tell which one is meant.

## Names

A repository is called after its directory. When two would clash, cgraph stops rather than let one
replace the other. Use `--name`:

```sh
cgraph index ~/work/api --name work-api
```

## Postgres

SQLite is the default and is fine for one machine. For an index that several machines read, use a
build with the `postgres` feature, which the released binaries have:

```sh
CGRAPH_DB=postgres://cgraph@db.internal/cgraph cgraph index ~/src/api
```

The connection is not encrypted, so keep it on a network you trust or go through a tunnel. One
writer at a time holds a lock, and readers always see a complete index, never one that is half
updated. Machines that query need no clones if they pass `--frozen`.

## In CI

```sh
cgraph index --verify     # exit code 1 if the index does not match a rebuild
cgraph contention --json  # collisions between open branches
```

CI needs full history. See [CI clones](/labs/cgraph/start/#ci-clones).

To leave the web server and its dependencies out of the build:

```sh
cargo install --locked --git https://github.com/Fraser-Isbester/cgraph cgraph --no-default-features
```
