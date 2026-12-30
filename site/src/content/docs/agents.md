---
title: Coding agents
description: Connect a coding agent to cgraph over the Model Context Protocol.
---

`cgraph mcp` speaks the [Model Context Protocol](https://modelcontextprotocol.io) over standard
input and output. The agent must start it where `cgraph` is on the `PATH` and inside the repository,
or with `-C <dir>` or `CGRAPH_DB` pointing at an index. For Claude Code:

```sh
claude mcp add cgraph -- cgraph mcp
```

For anything that reads a JSON configuration:

```json
{
  "mcpServers": {
    "cgraph": { "command": "cgraph", "args": ["mcp"] }
  }
}
```

## Tools

| Tool | Answers |
| --- | --- |
| `orient` | What is this codebase, where is it busy, what does most of it lean on? |
| `hot` | Which symbols, files or directories are changing? |
| `find` | Where is the thing with this name? |
| `impact` | What uses this, directly and transitively, and what usually changes with it? |
| `history` | Which commits really changed this, across renames and moves? |
| `in_flight` | Who is changing this on another branch right now? |

Every tool only reads. Answers are short text with ids and line numbers, cut to a size that
leaves room for work, and each says when there was more. The index catches up with git before each
answer.

## Limitations

Edges come from syntax and import rules, not from a compiler. A call through an interface, a
callback or reflection may be missing, and a match made by name alone says `inferred`. When
several methods share a name, calls through a value are linked to none of them, and `impact` says
so. Treat it as a strong list of places to look, not as proof that nothing else is affected.

Uncommitted changes are invisible, because git has no record of them.

## Without MCP

Every command that answers a question takes `--json`, with the same content and ids:

```sh
cgraph graph parse_config --json
cgraph hot --view delta --level file --json
```

The [command reference](/labs/cgraph/cli/) lists every command and flag.
