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

*Now:* `cgraph wiring`. The [design notes](site/src/content/docs/design.md) have
the measurements. On the last repositories it had never seen, 77 of 100 first-party containers led
to code, and 11 of those answers were wrong.

### 3. System map: how does it fit together?

- Open on systems instead of symbols, layered by dependency, showing new, old and hot. Drill down to
  the map that exists today.
- Link systems through shared libraries, protobuf and OpenAPI contracts, service names in
  configuration, and files that change together.

*Done when* the first screen is enough to sketch an unfamiliar architecture.

*Now:* the first page of `cgraph serve`, and `cgraph map`. OpenAPI contracts are not read yet.

### 4. Orientation brief: where to start?

- A reading order, the systems most depended on, the risky areas with reasons, and the documents
  older than the code they describe.
- Systems are described in the words of their own READMEs and doc comments.

*Done when* it is worth more than an hour of browsing.

*Now:* `cgraph brief`, the Brief page, and `orient` over MCP. The ranking of risky files was tested
against [where fixes landed](site/src/content/docs/design.md#where-fixes-land). Whether the
whole is worth that hour is for people to say.

### 5. Depth: how does this one work?

- More languages, starting with TypeScript, and better links through methods and interfaces.
- Accept SCIP indexes from anyone who has them.

*Now:* TypeScript and JavaScript are in, `cgraph index --scip` takes an index, and links are
[measured against compilers](site/src/content/docs/design.md#who-calls-whom): nearly all right, and seven to
nine in ten of the uses of a method found. More languages are open.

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
