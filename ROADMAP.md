# Roadmap: from hot code to understanding

cgraph 1.0 shows which code is changing. This roadmap is about the step before that: being dropped
into an organisation's repositories, with millions of lines of code, configuration, infrastructure
and documents, and finding out quickly what there is, where it lives, how it runs and where to
start reading.

## The rule

cgraph reads local git repositories and nothing else. No network, no builds, no credentials.
Whatever git cannot answer is shown as unresolved, with the reason. It is never left out silently,
and a guess is never shown as a fact.

## Milestones

### 1. Inventory: what is there?

- Classify every file: code, tests, configuration, infrastructure, CI, documents, generated,
  vendored.
- Find the systems, from package manifests, entry points, Dockerfiles and workloads. Show the size,
  languages, main authors, age and activity of each.

*Done when* it lists the systems in a folder of clones, and checking the list by hand finds few
missing or bogus ones.

*Now:* `cgraph systems`.

### 2. Wiring: how does it run?

- Follow each Kubernetes, Helm, Kustomize and Compose workload to its image, the Dockerfile that
  builds it, and the code that goes in.
- Match image names using the build and CI files in git. Add Terraform.

*Done when* most first-party workloads in real public repositories lead to code, and the share that
does not is reported.

*Now:* `cgraph wiring`, without Terraform. The [design notes](site/src/content/docs/design.md) have
the measurements. Between a quarter and three quarters of first-party workloads led to code in
repositories it had never seen, depending mostly on whether their conventions were known.

### 3. System map: how does it fit together?

- Open on systems instead of symbols, layered by dependency, showing new, old and hot. Drill down to
  the map that exists today.
- Link systems through shared libraries, protobuf and OpenAPI contracts, service names in
  configuration, and files that change together.

*Done when* the first screen is enough to sketch an unfamiliar architecture.

### 4. Orientation brief: where to start?

- A reading order, the systems most depended on, the risky areas with reasons, and the documents
  older than the code they describe.
- Systems are described in the words of their own READMEs and doc comments.

*Done when* it is worth more than an hour of browsing.

### 5. Depth: how does this one work?

- More languages, starting with TypeScript, and better links through methods and interfaces.
- Accept SCIP indexes from anyone who has them.

## Past the line

Registries, cloud APIs, live clusters and forge APIs are not planned. The unresolved list will show
which of them would be worth having. Git says what is declared, never what is running.

A language model is not part of cgraph either. The MCP server can hand this evidence to an agent,
which can write the prose.

## How this work is done

Everything lands in small commits on the `orientation` branch, which stays green. `main` is
untouched until the whole is worth merging. Milestones 1 and 2 carry the most risk, so they come
first, on the command line, and are measured on real public repositories before there is any
interface for them.
