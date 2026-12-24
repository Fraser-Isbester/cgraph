---
title: Heat
description: How activity becomes a number.
---

Heat answers "how much is this being worked on right now". One focused change adds up to 1, and
that amount halves every half-life, 14 days by default. A function changed today and two weeks ago
has a heat of 1.5.

## What adds heat

Each commit that [structurally changes](/labs/cgraph/content/) a symbol adds one event to it. Merge
commits add nothing, because the commits they bring in already did.

A commit that touches many symbols spreads itself thin. Up to 8 symbols count in full; past that,
the commit's 8 units are shared equally. A codemod over 800 functions gives each 0.01, and does
not make the whole repository look busy.

The heat of a file or directory is the sum of what is inside it.

## Trunk, all branches, and the difference

- **ci** counts commits whose work has reached trunk.
- **dev** counts every commit on any branch.
- **delta** is `dev − ci`: work in flight. It is never negative.

A branch that was squashed or rebased onto trunk counts once, as landed, even while the old branch
still exists. The same patch on two branches also counts once.

## When "now" is

Heat is measured at the newest commit in the index, not by your clock. The same commits give the
same numbers tomorrow and on every machine. `--as-of` moves the moment.

Times are when a commit was committed, not authored, so a rebased month-old commit counts as
recent work. Dates come from whoever made the commit, and a wrong clock gives a wrong answer.

## Trend

Trend compares heat at the chosen half-life with heat at four times that. Steady work gives 1
whatever its rate. Above 1.5 is shown as heating up and below 0.67 as cooling down.

## Risk

Risk is heat on all branches times log₂(1 + direct users). It is a sorting aid for reviews, not a
probability of anything.

## Why whole numbers

Heat is kept in fixed-point integers. Adding events in another order, or in another grouping, gives
the same bits, which is what lets an incremental index be compared exactly with a rebuilt one.
