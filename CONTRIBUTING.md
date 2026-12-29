# Contributing

You need Rust and a C compiler. Node is only for the site and the browser test.

```sh
cargo test --workspace                 # everything that needs no service, in seconds
cargo clippy --workspace --all-targets --all-features
cargo run -- serve                     # the interface, on this repository
```

The slower checks that CI also runs:

```sh
CGRAPH_FUZZ_CASES=2000 cargo test --release -p cgraph-engine --test differential
cargo kani -p cgraph-core              # cargo install --locked kani-verifier && cargo kani setup
CGRAPH_TEST_POSTGRES=postgres://… cargo test -p cgraph-store --features postgres
(cd e2e && npm ci && node smoke.mjs)
```

Two claims in the design notes come from public repositories. To measure again:

```sh
cargo run --release -p cgraph-lang --example links -- <checkout> <index.scip>   # links against a compiler's
python3 bench/fixes.py <clone>...                                              # which ranking finds fixes
```

The site is in `site`. `cli.md` is generated, so run `npm run cli` after changing an option:

```sh
cargo build && cd site && npm ci && npm run cli && npm run dev
```

The site's screenshots come from the running program. Retake them after the interface changes:

```sh
cargo build && cd e2e && npm ci && node screenshots.mjs
```

## Rules of the house

- Git is the only source of truth. A feature that needs a forge's API does not belong here.
- `core` stays free of I/O, clocks and dependencies.
- The store holds facts. If it can be computed, compute it.
- When an answer would be a guess, leave it out or mark it. Never let it pass for a fact.
- Changing how code is hashed or outlined means raising `EXTRACTOR_VERSION`.

[Design and proofs](site/src/content/docs/design.md) explains why.

## Releasing

Set the version in the root `Cargo.toml` (the workspace package and the five crates below it), add a
section to `CHANGELOG.md`, merge, and push a tag `vX.Y.Z`. CI builds, tests, attests and publishes.
The tag, the version and the changelog have to agree or nothing is published.
