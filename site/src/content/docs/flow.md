---
title: Flow and contention
description: Cycle time, throughput, collisions and coupling, and what each leaves out.
---

Flow is how work reaches trunk. Contention and coupling are where work overlaps. All of it is read
from git history, using the same [structural changes](/labs/cgraph/content/) that drive
[heat](/labs/cgraph/heat/).

## Arrivals

An arrival is one step on trunk's first-parent line: a merge, a squash or rebase recognised by
content, or a direct commit.

**Cycle time** runs from when the earliest commit of the arriving work was authored to when it
reached trunk. It is measured for merges and for
[recognised squashes](/labs/cgraph/content/#squashes-and-rebases). For a direct commit there is
nothing to measure, so it is left out and not counted as zero.

Because of that, cycle time always comes with its **coverage**: the share of arrivals it is based
on. A team that squashes and deletes branches will see a low number there, and should not lean on
the median. cgraph could ask the forge (the host of your pull requests), and does not: git is the
only source. To raise coverage, keep merged branches until the next fetch without `--prune`, or
merge with merge commits.

Time spent before the first commit is not in here, because git has no record of it.

## Contention

Two branches contend when both structurally change the same symbol and neither has landed. Git
would find some of these as merge conflicts later; it would miss two edits to different lines of
one function.

A **crossing** is the quieter case: one branch changes a function, and another changes code that
uses it. Both merge cleanly and may still be wrong together.

Crossings are found between repositories in a shared index too, with branches written as
`repository:branch`.

Branches stacked on each other do not contend over the commits they share, and neither do branches
that carry the same cherry-pick. Branches whose last commit is more than 90 days before the newest
one are stale and left out. Of the rest, at most the 200 with the newest last commits are compared
in each repository.

## Coupling

Two files are coupled when at least three commits changed both. The percentage is the share of the
less often changed file's commits that also changed the other. Commits over more than 25 files are
skipped, since they say nothing about pairs. A **hidden** pair has no import or call between them.

The commands that report these are in the [command reference](/labs/cgraph/cli/).
