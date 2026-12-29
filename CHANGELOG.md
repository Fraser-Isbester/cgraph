# Changelog

Versions follow [semantic versioning](https://semver.org). The command line, the JSON it
prints, the MCP tools and the HTTP API are the public interface. The index format is not:
a newer cgraph rebuilds an older index from git.

## Unreleased

- `cgraph systems` lists what is in a set of repositories: programs and packages, their size, age and
  activity, who works on them, and what they say about themselves. New, and its JSON may still change.
- `cgraph wiring` follows Kubernetes, Helm, Kustomize, Compose and Terraform workloads to the image
  they run, what builds it, and the code inside, and says why when it cannot. New, and its JSON may still change.
- The web page opens on a map of systems, whatever uses something above what it uses, linked by imports,
  gRPC contracts, configuration and shared commits, each with where it was read. Every box opens, down to
  files and the code map. `cgraph map` prints the same. New, and its JSON may still change.
- `cgraph serve` in a repository without an index shows its systems at once, and how far indexing is.
- `cgraph brief`, and a page and an MCP tool for it, says where to start: what to read first and why, the
  files most likely to need fixes, code that much relies on and nobody active knows, systems that change
  together for no visible reason, and documents that are out of date. New, and its JSON may still change.
- TypeScript and JavaScript are read down to functions, methods and types.
- Who calls whom now follows what a value is: declared types, constructors, results, fields, loops, embedding
  and inheritance. In Go, Rust and TypeScript a call is no longer linked to a method because the name is the only one of
  its kind, which was wrong a third of the time or more. Expect other numbers wherever dependents count.
- Go types are linked to the interfaces they satisfy, and overriding methods to what they override.
- `cgraph index --scip <FILE>` takes links from a compiler's index, file by file, for as long as the file
  is as the index describes it.
- MCP: `orient` gives that brief and no longer waits for an index. New tools `map` and `runs`.

## 1.0.0

First release.

- Structural index of Python, Go and Rust, from git objects alone, updated incrementally.
- Activity as heat: trunk, unlanded, and risk weighted by what depends on the code.
- Reverts, squash merges, moves and renames recognised by content.
- Contention between branches, on the same symbol and across a dependency.
- Several repositories fused into one graph, with edges between them.
- Web interface with a live map, time travel, hot list, branches and flow; static export.
- MCP server so that agents can ask the same questions.
- SQLite by default, Postgres as an option, both held to one contract.
- `cgraph verify`, which rebuilds the index from scratch and compares.
