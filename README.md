# cgraph

See where a codebase is alive.

cgraph reads git history, works out which functions and types each commit really changed, and maps
them as one graph you can watch, replay and question.

![The map of four Python projects, two of them being worked on](site/public/map.jpg)

<sub>Flask, Werkzeug, Jinja and Click fused into one graph, with history rebuilt from their
published releases.</sub>

```sh
curl -fsSL https://raw.githubusercontent.com/Fraser-Isbester/cgraph/main/scripts/install.sh | sh
cd your-repository
cgraph hot       # what is being worked on
cgraph serve     # the same, as a live map
```

- **Structure, not lines.** Reformatting, comments, renames and moves carry no heat.
- **Only git.** No forge API, tokens or network. Squashes and reverts are recognised by content.
- **Trunk and everything else.** See work in flight, and branches about to collide.
- **Many repositories, one graph.** Imports become edges across repository boundaries.
- **For agents too.** `cgraph mcp` answers over the Model Context Protocol.
- **Checked.** An incremental index equals a full rebuild, and `cgraph verify` checks yours.

Python, Go and Rust are read down to functions and types. Other files count as whole files.

[Documentation](https://fraser-isbester.github.io/cgraph/) ·
[Design and proofs](site/src/content/docs/design.md) · [Contributing](CONTRIBUTING.md) ·
[Changelog](CHANGELOG.md)

MIT licensed.
