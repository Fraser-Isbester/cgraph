---
title: Coding agents
description: Connect a coding agent to cgraph over the Model Context Protocol.
---

`cgraph mcp` speaks the [Model Context Protocol](https://modelcontextprotocol.io) over standard
input and output. For Claude Code:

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
| `orient` | Where do I start: what is here, what to read first, what to be careful with? |
| `map` | Which systems use which, and how is that known? |
| `runs` | Which code does each deployment run? |
| `hot` | Which symbols, files or directories are changing? |
| `find` | Where is the thing with this name? |
| `impact` | What uses this, directly and transitively, and what usually changes with it? |
| `history` | Which commits really changed this, across renames and moves? |
| `in_flight` | Who is changing this on another branch right now? |

The first three need no index and answer at once in a fresh clone. Every tool only reads. Answers are short text with ids and line numbers, cut to a size that
leaves room for work, and each says when there was more. The index catches up with git before each
answer.

## Limitations

Edges come from syntax, declared types and import rules, not from a compiler, unless you
[supply an index](../start/#links-from-a-compiler). A callback, reflection or a value of unknown type may be
missing, and a match made by name alone says `inferred`. When several methods share a name, `impact`
says that its list may be incomplete. Treat it as a strong list of places to look, not as proof that nothing else is affected.

Uncommitted changes are invisible, because git has no record of them.

## Without MCP

Every command that answers a question takes `--json`, with the same content and ids:

```sh
cgraph graph parse_config --json
cgraph hot --view delta --level file --json
```
