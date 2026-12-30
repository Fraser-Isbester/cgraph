---
title: What counts as a change
description: How cgraph decides that a commit changed a symbol, using structural hashes, and how it follows renames, reverts and squashes.
---

cgraph parses every version of a file with [tree-sitter](https://tree-sitter.github.io) and hashes
each symbol: a function, method, class or other named definition. This structural hash covers the
shape and the tokens of the code. It leaves out:

- whitespace, line breaks and trailing commas that a formatter would move
- comments and docstrings
- the symbol's own name
- the bodies of symbols nested in it, which have hashes of their own

Two versions with the same hash are the same code, and a commit between them did not change the
symbol. Editing a method changes the method and not its class. Only a change counted this way adds
[heat](/labs/cgraph/heat/).

In languages that cgraph does not parse, a file is one symbol, and any difference counts. Files
over 1 MiB are treated the same way.

## Renames and moves

When a symbol disappears and one with the same hash appears in the same commit, it was renamed or
moved. Its history and heat go with it. Whole files that moved unchanged are matched first, then
symbols that kept their name, then symbols that kept only their body. A match must be unique on
both sides, so two identical helpers are never confused, and symbols shorter than 16 tokens are not
matched by body alone.

A commit from a branch that had not seen the rename yet still counts for the symbol under its new
name, whichever came first by the clock.

A symbol that is renamed *and* edited in one commit reads as one deletion and one
addition.

## Deleted code

A symbol that no longer exists on any branch is not ranked. What happened to it still counts for
the file it was in, or for the closest directory that is left if the file is gone too.

## Reverts

- **Exact**: a commit whose changes are the precise inverse of those in a commit it descends from.
  A parallel branch that happens to go the other way undid nothing.
- **Reapplied**: the inverse of a revert.
- **Partial**: a commit that puts at least one symbol back into an earlier state.

Messages are never read. `git revert` with the message rewritten is found, and "revert" in the
message of an ordinary commit is ignored. Only exact reverts count in the revert rate, which is
their share of the trunk commits that changed anything, moves included. A partial
restoration is often ordinary work, and with release branches merged in turn it is routine.

## Squashes and rebases

Landed work counts once in [heat](/labs/cgraph/heat/) and gets a cycle time in
[flow](/labs/cgraph/flow/). A branch is landed when trunk contains its tip, or when some trunk commit makes exactly the change
that the whole branch makes, or when each of its commits has a twin on trunk. Changes are compared
by the lines added and removed and by the symbols those lines are in, not by line number or by
the lines around them. That is a little more forgiving of a rebase than `git patch-id`.

A commit is never a twin of something it was built on. Making a change again after it was reverted
is new work, on a branch as well as on trunk, and the second attempt is matched with trunk's second.

This needs the branch to still exist somewhere in your clone. If the branch was squashed *and*
deleted, git holds no trace of it, and cgraph counts one direct commit. If the squash was edited,
or conflicts were resolved in it, it no longer matches, and the branch stays unlanded until it is
deleted or goes stale.

## Generated and vendored code

Vendored directories, lockfiles and files that say they are generated are indexed, since
dependencies run through them. They are left out of rankings, and out of the map unless you turn
on **Other files**.
