---
title: Find your way around
description: From a folder of unfamiliar repositories to what there is, how it fits together, how it runs and where to start.
---

For the day you are handed code that nobody has explained. Clone what you were given into one folder
and ask:

```sh
cgraph brief ~/src/acme      # where to start, and why there
cgraph map ~/src/acme        # who uses whom
cgraph wiring ~/src/acme     # which code each deployment runs
cgraph systems ~/src/acme    # everything there is
```

A path is a repository or a folder of them; without one, it is the repository you are in. These four read
the newest commit on trunk directly, so they need no index and take about five seconds on nine million lines.
`cgraph serve` shows the same as pages. In an indexed repository it opens on the map of systems.

## Systems

A system is something with a manifest, an entry point, an image or a workload of its own: a service, a
command, a library, a chart. Each comes with its size, languages, age, activity and main author, and a
sentence about itself from its own manifest, README or doc comment. What is an example, a test or a
tool stays out until you add `--all`. Files in no system are counted, not hidden.

## The map

Whatever uses something is drawn above what it uses. Links come from

- **imports** in Go, Python, Rust, TypeScript, JavaScript, Java, Kotlin, Scala, C and C++, resolved
  through manifests and workspaces
- **gRPC contracts**: who serves a service and who has a client for it
- **configuration**: a workload that is given the address of another
- **commits** that change two systems together, which are shown apart, as a hint

`--why` prints the file and line that each link rests on. On the page, select a link to see the same. Every
box opens: into the systems in it, then its directories and files, and from a file into the
[map of functions](../interface/).

## Wiring

`cgraph wiring` starts from what runs (Kubernetes, Helm, Kustomize, Compose, Terraform) and follows the
image to whatever builds it and to the code that goes in. Each container gets one of four
answers: the code it runs, a third party's image, a third party's image configured here, or
*unresolved* with the reason. Answers that rest on names being alike are marked `inferred`.
`--unresolved` lists only what could not be followed, which is a fair list of questions to ask somebody.

## The brief

- **What to read, in order.** The documents about the whole, then the few systems that explain most of the
  rest, each with the reason, the files to open and who to ask.
- **Likely to need fixes next.** Files ranked by recent changes. This was tested against what happened
  next in twenty public repositories: see [where fixes land](../design/#where-fixes-land).
- **Much relied on, and nobody active knows it.** Code whose authors have all been gone for half a year.
- **Change together**, with nothing found that links them. Usually a contract nobody wrote down.
- **Documents not to believe**: those that mention files and directories that are gone.
- **What this could not see**, and why.

It is a selection from what git says. cgraph writes no prose of its own and no language model is
involved. If you want prose, [connect an agent](../agents/): it gets the same evidence through `orient`,
`map` and `runs`.

## What git cannot say

What is declared is not always what runs. cgraph never asks a cluster, a registry or a cloud account, so
images chosen at deploy time, hand-made changes and services without code here are missing or
unresolved. [Limits](../design/#limits) has the list.
