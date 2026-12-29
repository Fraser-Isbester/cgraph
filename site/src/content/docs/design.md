---
title: Design and proofs
description: How cgraph is built, what is guaranteed and how, and what it does not do.
---

## Layers

```
cli, server
└─ engine      git, incremental indexing, views
   ├─ store    SQLite, Postgres
   └─ lang     syntax, structural hashes, linking
      └─ core  heat, partition, lineage, reverts
```

Each layer uses only those below it. `core` does no I/O, reads no clock and has no dependencies,
which is what makes its proofs apply to the code that ships.

The store holds facts and nothing derived: commits, what each one changed, branch tips and file
outlines. Heat, reverts, contention and the graph are computed when asked, from the facts, so a
better definition never needs a migration.

## Decisions

**Cycle time comes from git alone.** The plan left open whether to import pull request metadata to
see squash merges. cgraph matches squashes by content, says how much of the arriving work its
number covers, and leaves the rest unmeasured. Importing metadata would add a second source of truth to save a number
whose coverage is already reported.

**The map is interactive.** The alternative was a ranked table with small graphs.
Seeing where activity sits in the structure is the reason to have a graph at all. All map heat is computed in
the browser from raw events, so moving through time needs no server.

**Proofs cover arithmetic; tests cover the graph algorithms.** Bounded model checking suits integer
arithmetic and merge algebra. It does not cope with code that allocates and hashes, so the graph
algorithms are checked against naive models on every small commit graph instead.

**Trunk is never inferred from a branch name.** It comes from configuration, the remote's default or the current branch.

**Symbols are tracked across renames.** A rename is recorded as a move at a commit, and the
past is read through it. Nothing stored is rewritten.

## Invariants

| Always true | How it is held |
| --- | --- |
| `dev ≥ ci` for every symbol | By construction: the difference is what is stored. Proven with Kani |
| Order and grouping of events never change heat | Integer addition. Proven with Kani |
| Decay never amplifies and never overflows | Proven with Kani for all inputs; monotonic in age by an exhaustive sweep |
| One commit adds at most 8 units of heat | Proven with Kani |
| Combining evidence for an edge can only strengthen it | A semilattice. Laws proven with Kani |
| Trunk, unlanded, landed, duplicate and unreachable split all commits | Checked against a naive model on every commit graph of up to five commits, and on random larger ones |
| Incremental index equals a full rebuild | Random histories with merges, squashes, reverts, moved files, force pushes, deleted branches and clones cut short and deepened, indexed step by step and at once, compared byte by byte. 1,500 on each pull request and 10,000 a week |
| Readers see whole indexes only | New commits are staged out of sight and revealed in one transaction, rebuilds included. Tested on both databases |
| SQLite and Postgres behave the same | One contract test suite, equal digests |
| Nothing over HTTP can write | Read-only handle, every other verb refused, tested on every route |
| The same commits give the same answers | No clock, no randomness, no hash order in any result |

`cgraph verify` runs the last checks that make sense on your own data: referential integrity,
conservation of heat, `dev ≥ ci`, and a rebuild from scratch compared by digest. Two indexes of the same refs
have the same digest whatever path led to them.

## Extension points

- **`EdgeProvider`** takes edges from anything that knows more, such as a SCIP or LSIF index. Every
  edge carries its provenance, and better evidence outranks a guess without deleting anything.
- **`Store`** is a small trait, so other databases need no change above it.
- **`core` takes digests and indices**, so another way of hashing code, or another version control
  system, would stay below it.

## From what runs to its code

`cgraph systems` and `cgraph wiring` read the newest trunk commit of each repository directly and
need no index. Wiring goes from a container to its image, from the image to whatever builds it, and
from there to a system. It reads Kubernetes objects, Helm charts, Kustomize, Compose and Terraform for
the first step, and CI workflows, makefiles, scripts, Compose, Skaffold and Cloud Build files for the second.

Nothing is run. Helm templates are filled in from the chart's own default values, Terraform from the
defaults of its variables and the modules in the same repository, and text that
depends on anything outside git stays a hole that no name is matched through. Every container gets
one of four answers: the code it runs, a third party's image, a third party's image configured
here, or unresolved with the reason. Code is *declared* when files state every step, and *inferred*
when one step rests on names or places being alike. `--why` shows the steps.

It is a reading of conventions, so it was measured on public repositories that it had not been
developed against. The share is of containers that look first-party, on the first run:

| Unseen repositories | Led to code | Then |
| --- | --- | --- |
| 9, among them Airflow, KServe and PostHog | 109 of 158 | 122 of 150 |
| 10, among them Mimir, KubeRay and Dagster | 56 of 217 | 184 of 212 |
| 8, among them Superset, Langfuse and KEDA | 64 of 89 | 57 of 89 |
| 9, among them Windmill, Flyte and RisingWave | 77 of 100 | 82 of 99 |

*Then* is after fixing the general causes, so it is no longer an unseen result. In the second row one
convention in one repository accounted for 119 of the misses. The answers were also checked by hand:
12 of the 64 were wrong, and 11 of the 77. Those are fixed, some by becoming unresolved, but expect
something like it on your own repositories: seven in ten first-party containers followed, far fewer
where one unusual convention rules, and one answer in seven wrong. `--why` shows what an answer rests on.

## Limits

- Edges are syntactic. Calls through interfaces, callbacks and reflection are missed, and edges
  matched by name alone are marked `inferred`. When several methods share a name, a call through a
  value is linked to none of them, and the symbol says its users may be incomplete.
- Edits made while resolving a conflict in a merge commit are not attributed to anyone.
- A squash of a deleted or edited branch is one direct commit.
- Tags and stashes are not looked at. Branches and remote branches are.
- One person with two email addresses is two authors. `.mailmap` is not read.
- SHA-1 repositories only.
- Postgres connections are not encrypted.
- Submodules are other repositories: index them as such.
- Wiring shows what git declares, never what is running. Values given to Helm at install time, images
  named in environment variables, Bazel, and Terraform modules from elsewhere are not followed, and
  a `range` in a Helm template is left out.
- One large Go module or Python package is one system, however many parts it has.

## Speed

Measured on a small cloud machine with a release build:

| Repository | First index | Any question | `verify` |
| --- | --- | --- | --- |
| 20,000 small generated commits over 400 files | 6.4 s | 0.2 s | 5.8 s |
| 120 published releases of Tokio, about 600 files | 4.0 s | 0.2 s | 3.9 s |

After the first index, only new commits are read.

## Not planned

Runtime tracing, deployment metrics, anything needing a forge's API or webhooks, and the source of
dependencies that are not vendored.
