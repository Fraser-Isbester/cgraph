# cgraph

See which code is changing, from git history.

cgraph reads git history, works out which functions and types each commit really changed, and maps
them as one graph you can watch, replay and question.

![The map of four Python projects, two of them being worked on](assets/map.jpg)

<sub>Flask, Werkzeug, Jinja and Click fused into one graph, with history rebuilt from their
published releases.</sub>

```sh
brew install --cask fraser-isbester/tap/cgraph
cd your-repository
cgraph brief     # where to start, if the code is new to you
cgraph hot       # what is being worked on
cgraph serve     # all of it, as a live map
```

Or connect it to a coding agent over MCP:

```sh
claude mcp add cgraph -- cgraph mcp
```

- **From a folder of clones to a picture.** What systems there are, how they fit together, which code each
  deployment runs, and what to read first, each with its evidence.
- **Structure, not lines.** Reformatting, comments, renames and moves carry no heat.
- **Only git.** No forge API, tokens or network. Squashes and reverts are recognised by content.
- **Trunk and everything else.** See work in flight, and branches about to collide.
- **Many repositories, one graph.** Imports become edges across repository boundaries.
- **For agents too.** `cgraph mcp` answers over the Model Context Protocol.
- **Checked.** An incremental index equals a full rebuild, and `cgraph verify` checks yours.

Python, Go, Rust, TypeScript and JavaScript are read down to functions and types. Other files count as
whole files. Links are [measured against compilers](site/src/content/docs/design.md#who-calls-whom),
and a SCIP index can supply what syntax cannot tell.

[Documentation](https://fraser.isbester.com/labs/cgraph/) ·
[Design and proofs](site/src/content/docs/design.md) · [Contributing](CONTRIBUTING.md) ·
[Changelog](CHANGELOG.md)

MIT licensed.
