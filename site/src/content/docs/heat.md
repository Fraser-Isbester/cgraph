---
title: Heat
description: How cgraph turns commits into heat, covering decay, wide commits, trunk and branches, trend and risk.
---

Heat answers "how much is this being worked on right now". One focused change adds up to 1, and
that amount halves every half-life: the time it takes a change to lose half its weight, 14 days by
default. A function changed today and two weeks ago has a heat of 1.5.

`--half-life` sets another period, as in `cgraph hot --half-life 30d`. The flags are listed in the
[command reference](/labs/cgraph/cli/).

## How commits add heat

Each commit that [structurally changes](/labs/cgraph/content/) a symbol adds one event to it. Merge
commits add nothing, because the commits they bring in already did.

A commit that touches many symbols adds less to each. Up to 8 symbols count in full; past that,
the commit's 8 units are shared equally. A codemod over 800 functions gives each 0.01, and does
not make the whole repository look busy.

The heat of a file or directory is the sum of what is inside it.

A change older than 32 half-lives adds nothing. With the default that is 448 days.

## Trunk and branches

- **ci** counts commits whose work has reached trunk.
- **dev** counts every commit on any branch.
- **delta** is `dev − ci`: work in flight. It is never negative.

`cgraph hot` ranks by dev unless `--view` names `ci`, `delta` or `risk`.

A branch that was squashed or rebased onto trunk counts once, as landed, even while the old branch
still exists. The same patch on two branches also counts once.

## Reference time

Heat is measured at the newest commit in the index, not by your clock. The same commits give the
same numbers tomorrow and on every machine. `--as-of` moves the moment.

Times are when a commit was committed, not authored, so a rebased month-old commit counts as
recent work. Dates come from whoever made the commit, and a wrong clock gives a wrong answer. A
commit dated after the reference time counts as made at that time.

## Trend

Trend is four times the heat at the chosen half-life, divided by the heat at four times that
half-life. Steady work gives 1 whatever its rate. 1.5 or more is shown as heating up and 0.67 or
less as cooling down. A symbol with no heat at the longer half-life has no trend.

## Risk

Risk is heat on all branches (dev) times log₂(1 + direct users), where a direct user is a symbol
that calls or imports this one. A symbol nothing uses has a risk of 0. It is a sorting aid for
reviews, not a probability of anything.

## Integer arithmetic

Heat is kept in fixed-point integers with 32 fractional bits. Adding events in another order, or
in another grouping, gives the same bits, which is what lets an incremental index be compared
exactly with a rebuilt one. The guarantees are listed under
[Design and proofs](/labs/cgraph/design/).
