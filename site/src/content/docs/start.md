---
title: Get started
description: Install cgraph, index a repository and read the first answers.
---

cgraph is one binary. It needs a git repository and nothing else: no account, token, server or
even the `git` command.

## Install

With [Homebrew](https://brew.sh) on macOS or Linux:

```sh
brew install --cask fraser-isbester/tap/cgraph
```

Or with the install script (downloads a release for Linux or macOS, verifies its checksum and puts
it in `~/.local/bin`):

```sh
curl -fsSL https://raw.githubusercontent.com/Fraser-Isbester/cgraph/main/scripts/install.sh | sh
```

Windows archives are on the
[releases page](https://github.com/Fraser-Isbester/cgraph/releases). Each archive also carries a
build attestation, which `gh attestation verify <archive> --repo Fraser-Isbester/cgraph` checks.

From source, with Rust 1.90 or newer and a C compiler:

```sh
cargo install --locked --git https://github.com/Fraser-Isbester/cgraph cgraph
```

`cgraph` on crates.io is an unrelated package.

## First commands

Inside a repository:

```sh
cgraph brief          # where to start, if the code is new to you
cgraph hot            # what is being worked on
cgraph serve          # all of it, as a page: http://127.0.0.1:7420
```

With several unfamiliar repositories, begin with [Find your way around](../orient/).

There is no setup step. The first command builds the index and later ones bring it up to date
with whatever you have fetched or committed. The index lives in `.git/cgraph/`, so it never shows
up in your working tree, and deleting it loses nothing.

Python, Go, Rust, TypeScript and JavaScript are read down to functions, methods and types. Files in
other languages count as whole files.

## Query one symbol

```sh
cgraph show Server.run         # heat, users, history, authors, branches touching it
cgraph graph Server.run        # everything a change could reach
cgraph contention              # branches about to collide
cgraph flow                    # how long work takes to reach trunk
```

A name can be the end of an id, as long as only one thing matches. Full ids look like
`repo:path/to/file.py::Class.method`.

## Links from a compiler

cgraph works out who calls whom from the source alone, which finds seven to nine in ten of the methods
used. If you have a [SCIP](https://github.com/scip-code/scip) index, which `scip-go`,
`scip-typescript`, `scip-python` and `rust-analyzer scip` write, hand it over and get the rest:

```sh
scip-go                              # in a clean checkout of trunk
cgraph index --scip index.scip
```

What the index says about a file is used until that file changes. A file that is no longer as the index
describes it is left out and counted, so an old index costs completeness and never correctness.
`--rebuild` forgets it, so pass it again then.

## Trunk branch

cgraph does not infer trunk from names like `main` or `master`. It uses the first of these that exists:

1. what you pinned with `cgraph index --trunk <branch>`
2. `git config cgraph.trunk <branch>`
3. the remote's own default branch (`refs/remotes/origin/HEAD`)
4. the branch you have checked out

If a clone predates a change of default branch, run `git remote set-head origin --auto`.

## CI clones

A shallow clone works but only knows the history it has, and the oldest commit in it is treated
as a starting point, not as a burst of activity. Fetch everything for useful numbers; in GitHub
Actions that is `fetch-depth: 0`. Partial clones (`--filter=blob:none`) are refused, because
reading a missing file would need the network.
