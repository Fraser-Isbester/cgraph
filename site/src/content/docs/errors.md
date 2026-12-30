---
title: Errors and settings
description: Where the index is kept, the environment variables cgraph reads, and what each error message means.
tableOfContents:
  maxHeadingLevel: 2
---

## Where the index is kept

Without `--db`, the index is the file `cgraph/index.db` inside the repository's git directory.
All worktrees of the repository share it, and `git status` does not show it. Everything in it
comes from git, so it is safe to delete: the next command builds it again.

## Environment variables

| Variable | Effect |
| --- | --- |
| `CGRAPH_DB` | The index to use, the same as `--db`: a file, or a `postgres://` URL |
| `NO_COLOR` | When set, output has no colour. Output that is not going to a terminal never has colour |

## How errors are reported

When cgraph cannot run, it prints one message on standard error, starting with `cgraph:`, and
exits with code 2. A check that ran and found a difference exits with code 1 instead. A closed
pipe, as in `cgraph hot | head`, is not an error.

A command line that cannot be read, such as an unknown option or a value that is not a duration,
is reported before cgraph runs. That message starts with `error:` and names the option, and the
exit code is also 2.

## Messages

The text in each heading is the part of the message that stays the same.

### `run cgraph inside a git repository, or name an index with --db`

No git repository was found from the current directory. Change into one, point at one with
`-C <DIR>`, or name an existing index with `--db`.

### `this is a partial clone: file contents are missing locally and cgraph never fetches`

cgraph reads file contents from local git objects and does not use the network. Run
`git fetch --unfilter --refetch` first, as the message says.

### `the index was written by an incompatible cgraph`

The index file has a different schema version from the one this cgraph needs. Delete the file
and run `cgraph index` again.

### `no index at <FILE> (run cgraph index first)`

A command was asked to read an index file that does not exist, for example with `--frozen`
before anything has been indexed. Run `cgraph index`, or drop `--frozen`.

### `the index is empty (run cgraph index first)`

The index exists but holds no repository yet. Run `cgraph index`.

### `nothing in the index matches "<NAME>"`

`show` and `graph` take an id, or the end of one. Nothing ends with the text given. `cgraph hot
<FILTER>` lists ids containing some text.

### `"<NAME>" is ambiguous:`

More than one id ends with the text given. The message lists them. Give a longer end of the
id, or the whole id.

### `several repositories need a shared index: add --db <file>`

`cgraph index` was given more than one path without `--db`. Each repository's default index
is its own, so a shared one has to be named.

### `--name applies to one repository at a time`

`cgraph index --name` was given more than one path. Index them one at a time to name them.

### `this index already has a repository called "<NAME>"`

A shared index already holds a different repository with the same name. Give this one another
name with `--name`, or replace the stored one with `--rebuild`.

### `trunk "<NAME>" is not a branch in this repository`

The branch given to `cgraph index --trunk` does not exist. Name an existing branch, or use
`auto` to detect it again.

### `"<TEXT>" is not a duration (try 36h, 14d or 8w)`

`--half-life` takes a whole number followed by `h`, `d` or `w`. A number with no unit is in
days. Zero is not accepted.

### `"<TEXT>" is not a date (try 2025-06-30)`

`--as-of` takes a date as `YYYY-MM-DD`, or Unix seconds. A date means the end of that day in
UTC.

### `this build of cgraph has no Postgres support (enable the postgres feature)`

`--db` or `CGRAPH_DB` names a `postgres://` URL, and this binary was built without the
`postgres` feature. Use a file, or a build that has the feature.
