---
title: Command reference
description: Every command, option and exit code.
---

The commands you will use most are `cgraph hot`, `cgraph show` and `cgraph serve`. Any of them
brings the index up to date first, so there is nothing to run before them.

## Options for every command

- `--db <FILE|URL>` or `CGRAPH_DB`: which index to use. The default is inside `.git`.
- `-C, --repo <DIR>`: act as if started there. Relative paths, `--db` included, are read from there.
- `--json`: one JSON document on standard output, from every command that answers a question.
  `serve`, `export`, `mcp` and `graph --format dot` or `mermaid` ignore it. Fields may be added in minor versions and are
  not renamed or removed.
- `--frozen`: do not catch up with git first.

## Views

| `--view` | Ranks by |
| --- | --- |
| `dev` | activity on every branch, trunk included (default) |
| `ci` | activity that has reached trunk |
| `delta` | activity that has not |
| `risk` | activity on every branch, times log₂(1 + direct users). |

## Exit codes

| Code | Means |
| --- | --- |
| 0 | It worked |
| 1 | A check failed: `verify` or `index --verify` found a difference |
| 2 | It could not run: bad arguments, no repository, an ambiguous name |

<!-- Generated from --help by labs-cli-docs. Do not edit below. -->

## cgraph

```text wrap
See which code is changing, from git history.

cgraph reads git history, works out which functions and types each commit really changed, and links them into a graph. Everything comes from local git objects: no forge API, no network.

Usage: cgraph [OPTIONS] <COMMAND>

Commands:
  index       Bring the index up to date. Other commands do this by themselves
  hot         Rank code by recent activity
  status      Summarise the whole index
  show        Everything known about one symbol, file or directory
  graph       What a change to a symbol could affect
  contention  Branches changing the same code at the same time
  flow        How work reaches trunk
  reverts     Work that was undone, found by content
  coupling    Files that change together
  systems     List the systems in some repositories, and what else is in them
  wiring      Follow what runs back to the code it runs
  brief       Say where to start: what to read first, what to be careful with, what not to believe
  map         Show how systems fit together: who uses whom, and how that is known
  verify      Check the index: its invariants, and that a rebuild gives the same result
  serve       Browse the index in a web page
  export      Write the web page and its data as static files
  mcp         Answer questions from a coding agent, over stdio (Model Context Protocol)
  help        Print this message or the help of the given subcommand(s)

Options:
      --db <FILE|URL>
          Index to use: a file, or a postgres:// URL. Defaults to one inside the repository's .git directory

          [env: CGRAPH_DB]

  -C, --repo <DIR>
          Act as if started in this directory

      --json
          Print JSON

      --frozen
          Answer from the index as it is, without catching up with git first

  -h, --help
          Print help (see a summary with '-h')

  -V, --version
          Print version
```

## cgraph index

```text wrap
Bring the index up to date. Other commands do this by themselves

Usage: cgraph index [OPTIONS] [PATHS]...

Arguments:
  [PATHS]...  Repositories to index. Several can share one index: add --db

Options:
      --db <FILE|URL>   Index to use: a file, or a postgres:// URL. Defaults to one inside the repository's .git directory [env: CGRAPH_DB]
      --name <NAME>     Name for the repository, instead of its directory's
  -C, --repo <DIR>      Act as if started in this directory
      --trunk <BRANCH>  Branch to treat as trunk from now on, or `auto` to detect it again
      --json            Print JSON
      --rebuild         Start over from nothing
      --frozen          Answer from the index as it is, without catching up with git first
      --scip <FILE>     SCIP index of the repository, for links as a compiler sees them. Holds for each file until it changes
      --verify          Then prove the result equal to a rebuild
  -h, --help            Print help
```

## cgraph hot

```text wrap
Rank code by recent activity

Usage: cgraph hot [OPTIONS] [FILTER]

Arguments:
  [FILTER]
          Only ids containing this text

Options:
      --db <FILE|URL>
          Index to use: a file, or a postgres:// URL. Defaults to one inside the repository's .git directory

          [env: CGRAPH_DB]

      --view <VIEW>
          What to rank by

          Possible values:
          - ci:    Trunk only
          - dev:   Every branch
          - delta: Only what has not reached trunk
          - risk:  Every branch, weighted by how much depends on it

          [default: dev]

  -C, --repo <DIR>
          Act as if started in this directory

      --level <LEVEL>
          [default: symbol]
          [possible values: symbol, file, dir]

      --json
          Print JSON

  -n, --limit <LIMIT>
          [default: 20]

      --frozen
          Answer from the index as it is, without catching up with git first

      --half-life <HALF_LIFE>
          Time for activity to lose half its weight, such as 36h, 14d or 8w

          [default: 14d]

      --as-of <WHEN>
          Look at the past: YYYY-MM-DD or Unix seconds

      --all
          Include unparsed, generated and vendored files

  -h, --help
          Print help (see a summary with '-h')
```

## cgraph status

```text wrap
Summarise the whole index

Usage: cgraph status [OPTIONS]

Options:
      --db <FILE|URL>          Index to use: a file, or a postgres:// URL. Defaults to one inside the repository's .git directory [env: CGRAPH_DB]
      --half-life <HALF_LIFE>  [default: 14d]
  -C, --repo <DIR>             Act as if started in this directory
      --json                   Print JSON
      --frozen                 Answer from the index as it is, without catching up with git first
  -h, --help                   Print help
```

## cgraph show

```text wrap
Everything known about one symbol, file or directory

Usage: cgraph show [OPTIONS] <SYMBOL>

Arguments:
  <SYMBOL>  An id, or the end of one: `Server.run`, `src/main.rs`

Options:
      --db <FILE|URL>          Index to use: a file, or a postgres:// URL. Defaults to one inside the repository's .git directory [env: CGRAPH_DB]
      --half-life <HALF_LIFE>  [default: 14d]
  -C, --repo <DIR>             Act as if started in this directory
      --json                   Print JSON
      --frozen                 Answer from the index as it is, without catching up with git first
  -h, --help                   Print help
```

## cgraph graph

```text wrap
What a change to a symbol could affect

Usage: cgraph graph [OPTIONS] <SYMBOL>

Arguments:
  <SYMBOL>  An id, or the end of one

Options:
  -d, --depth <DEPTH>    [default: 2]
      --db <FILE|URL>    Index to use: a file, or a postgres:// URL. Defaults to one inside the repository's .git directory [env: CGRAPH_DB]
  -C, --repo <DIR>       Act as if started in this directory
      --uses             Follow what it uses, instead of what uses it
      --json             Print JSON
  -n, --limit <LIMIT>    [default: 100]
      --format <FORMAT>  [default: tree] [possible values: tree, dot, mermaid]
      --frozen           Answer from the index as it is, without catching up with git first
  -h, --help             Print help
```

## cgraph contention

```text wrap
Branches changing the same code at the same time

Usage: cgraph contention [OPTIONS]

Options:
      --db <FILE|URL>  Index to use: a file, or a postgres:// URL. Defaults to one inside the repository's .git directory [env: CGRAPH_DB]
  -n, --limit <LIMIT>  [default: 20]
  -C, --repo <DIR>     Act as if started in this directory
      --json           Print JSON
      --frozen         Answer from the index as it is, without catching up with git first
  -h, --help           Print help
```

## cgraph flow

```text wrap
How work reaches trunk

Usage: cgraph flow [OPTIONS]

Options:
      --db <FILE|URL>  Index to use: a file, or a postgres:// URL. Defaults to one inside the repository's .git directory [env: CGRAPH_DB]
  -C, --repo <DIR>     Act as if started in this directory
      --json           Print JSON
      --frozen         Answer from the index as it is, without catching up with git first
  -h, --help           Print help
```

## cgraph reverts

```text wrap
Work that was undone, found by content

Usage: cgraph reverts [OPTIONS]

Options:
      --db <FILE|URL>  Index to use: a file, or a postgres:// URL. Defaults to one inside the repository's .git directory [env: CGRAPH_DB]
  -n, --limit <LIMIT>  [default: 20]
  -C, --repo <DIR>     Act as if started in this directory
      --json           Print JSON
      --frozen         Answer from the index as it is, without catching up with git first
  -h, --help           Print help
```

## cgraph coupling

```text wrap
Files that change together

Usage: cgraph coupling [OPTIONS]

Options:
      --db <FILE|URL>  Index to use: a file, or a postgres:// URL. Defaults to one inside the repository's .git directory [env: CGRAPH_DB]
  -n, --limit <LIMIT>  [default: 20]
  -C, --repo <DIR>     Act as if started in this directory
      --hidden         Only pairs with no visible dependency between them
      --json           Print JSON
      --frozen         Answer from the index as it is, without catching up with git first
  -h, --help           Print help
```

## cgraph systems

```text wrap
List the systems in some repositories, and what else is in them

Reads git directly, so nothing has to be indexed first. New, and its JSON may still change.

Usage: cgraph systems [OPTIONS] [PATHS]...

Arguments:
  [PATHS]...
          Repositories, or folders of them

Options:
      --all
          Include examples, tests and tools

      --db <FILE|URL>
          Index to use: a file, or a postgres:// URL. Defaults to one inside the repository's .git directory

          [env: CGRAPH_DB]

  -C, --repo <DIR>
          Act as if started in this directory

  -n, --limit <LIMIT>
          [default: 50]

      --json
          Print JSON

      --frozen
          Answer from the index as it is, without catching up with git first

  -h, --help
          Print help (see a summary with '-h')
```

## cgraph wiring

```text wrap
Follow what runs back to the code it runs

Reads Kubernetes, Helm, Kustomize, Compose and Terraform files, finds what builds each image, and says where the trail ends when it does. New, and its JSON may still change.

Usage: cgraph wiring [OPTIONS] [PATHS]...

Arguments:
  [PATHS]...
          Repositories, or folders of them

Options:
      --all
          Include examples, tests and tools

      --db <FILE|URL>
          Index to use: a file, or a postgres:// URL. Defaults to one inside the repository's .git directory

          [env: CGRAPH_DB]

  -C, --repo <DIR>
          Act as if started in this directory

      --why
          Show how each link was made

      --json
          Print JSON

      --unresolved
          Only what could not be followed

      --frozen
          Answer from the index as it is, without catching up with git first

  -h, --help
          Print help (see a summary with '-h')
```

## cgraph brief

```text wrap
Say where to start: what to read first, what to be careful with, what not to believe

Picks the systems that explain the most and the files in them to open, each with the reason; the files most likely to need fixes, code that much relies on and nobody active knows, and documents that mention what is gone. New, and its JSON may still change.

Usage: cgraph brief [OPTIONS] [PATHS]...

Arguments:
  [PATHS]...
          Repositories, or folders of them

Options:
      --db <FILE|URL>
          Index to use: a file, or a postgres:// URL. Defaults to one inside the repository's .git directory

          [env: CGRAPH_DB]

  -C, --repo <DIR>
          Act as if started in this directory

      --json
          Print JSON

      --frozen
          Answer from the index as it is, without catching up with git first

  -h, --help
          Print help (see a summary with '-h')
```

## cgraph map

```text wrap
Show how systems fit together: who uses whom, and how that is known

Reads imports, gRPC contracts, the addresses that services are configured with, and commits that changed several systems. New, and its JSON may still change.

Usage: cgraph map [OPTIONS] [PATHS]...

Arguments:
  [PATHS]...
          Repositories, or folders of them

Options:
      --db <FILE|URL>
          Index to use: a file, or a postgres:// URL. Defaults to one inside the repository's .git directory

          [env: CGRAPH_DB]

      --in <PLACE>
          Look inside one place, written `repository:directory`

      --all
          Include examples, tests and tools

  -C, --repo <DIR>
          Act as if started in this directory

      --json
          Print JSON

      --why
          Show what each link rests on

      --frozen
          Answer from the index as it is, without catching up with git first

  -h, --help
          Print help (see a summary with '-h')
```

## cgraph verify

```text wrap
Check the index: its invariants, and that a rebuild gives the same result

Usage: cgraph verify [OPTIONS]

Options:
      --db <FILE|URL>  Index to use: a file, or a postgres:// URL. Defaults to one inside the repository's .git directory [env: CGRAPH_DB]
      --quick          Skip the rebuild
  -C, --repo <DIR>     Act as if started in this directory
      --json           Print JSON
      --frozen         Answer from the index as it is, without catching up with git first
  -h, --help           Print help
```

## cgraph serve

```text wrap
Browse the index in a web page

Usage: cgraph serve [OPTIONS]

Options:
      --db <FILE|URL>      Index to use: a file, or a postgres:// URL. Defaults to one inside the repository's .git directory [env: CGRAPH_DB]
      --host <HOST>        [default: 127.0.0.1]
  -C, --repo <DIR>         Act as if started in this directory
  -p, --port <PORT>        [default: 7420]
      --allow-host <NAME>  Host name to answer to, besides localhost and plain addresses
      --json               Print JSON
      --frozen             Answer from the index as it is, without catching up with git first
      --no-watch           Do not follow new commits
  -h, --help               Print help
```

## cgraph export

```text wrap
Write the web page and its data as static files

Usage: cgraph export [OPTIONS] <DIR>

Arguments:
  <DIR>

Options:
      --db <FILE|URL>  Index to use: a file, or a postgres:// URL. Defaults to one inside the repository's .git directory [env: CGRAPH_DB]
  -C, --repo <DIR>     Act as if started in this directory
      --json           Print JSON
      --frozen         Answer from the index as it is, without catching up with git first
  -h, --help           Print help
```

## cgraph mcp

```text wrap
Answer questions from a coding agent, over stdio (Model Context Protocol)

Usage: cgraph mcp [OPTIONS]

Options:
      --db <FILE|URL>  Index to use: a file, or a postgres:// URL. Defaults to one inside the repository's .git directory [env: CGRAPH_DB]
  -C, --repo <DIR>     Act as if started in this directory
      --json           Print JSON
      --frozen         Answer from the index as it is, without catching up with git first
  -h, --help           Print help
```
