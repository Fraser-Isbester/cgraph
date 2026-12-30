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

Or with the install script, which downloads a release for Linux or macOS, verifies its checksum and
puts it in `~/.local/bin`:

```sh
curl -fsSL https://raw.githubusercontent.com/Fraser-Isbester/cgraph/main/scripts/install.sh | sh
```

Set `CGRAPH_BIN` to install into another directory and `CGRAPH_VERSION` to pick a release. The
script tells you if the directory is not on your `PATH`.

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
cgraph hot            # what is being worked on
cgraph serve          # the same, as a map: http://127.0.0.1:7420
```

To run against a repository elsewhere, add `-C <dir>`.

There is no setup step. The first command builds the index and later ones bring it up to date
with whatever you have fetched or committed. The index lives in `.git/cgraph/`, so it never shows
up in your working tree, and deleting it loses nothing.

Python, Go and Rust are read down to functions, methods and types. Files in other languages count
as whole files.

## Query one symbol

```sh
cgraph show Server.run         # heat, users, history, authors, branches touching it
cgraph graph Server.run        # everything a change could reach
cgraph contention              # branches about to collide
cgraph flow                    # how long work takes to reach trunk
```

A name can be the end of an id, as long as only one thing matches. Full ids look like
`repo:path/to/file.py::Class.method`.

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

## Next

- [The web interface](/labs/cgraph/interface/): how to read the map.
- [Coding agents](/labs/cgraph/agents/): connect an agent over MCP.
- [Multiple repositories](/labs/cgraph/fused/): several repositories in one index.
- [Heat](/labs/cgraph/heat/): what the numbers mean.
- [Command reference](/labs/cgraph/cli/): every command and flag.
