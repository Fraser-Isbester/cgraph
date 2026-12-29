---
title: The web interface
description: How to read the map, and what the other pages show.
---

`cgraph serve` opens a read-only page on your own machine. It follows your repository: commit or
fetch, and within a couple of seconds the page updates and a ripple marks what changed.

## Systems

![The systems of cgraph's own repository](../../assets/systems.jpg)

The first page shows the systems in what you indexed, and whatever uses something above what it uses.
A box says what the system is, in its own words where it has any, and how large it is.

- **The bar at its edge** is heat: the brighter, the more was changed lately.
- **A line** is a dependency: grey for imports, blue for a gRPC contract or an address in
  configuration, dashed where cgraph is guessing. Yellow lines go up instead of down, which is where layers are
  crossed. Lines that follow from others show when you point at a box.
- **Select a box** for its links, each with the file and line it was read from, and for the systems
  that change together with it.
- **Open a box** to go in, down to files. The trail at the top leads back out.

[Find your way around](../orient/) says where all this comes from.

## Brief

Where to start reading and why, what is likely to need fixes, what nobody active knows, and which documents
are out of date. Every name leads to its place on the map.

## Code

![The map with one function selected](../../assets/detail.jpg)

- **A circle is a file.** Dots inside it are its functions, methods and types; bigger dots are
  longer. Files that depend on each other sit close together, and so do files in one directory.
- **Colour is heat.** Dark is cold, orange is warm, white is hottest. The scale is relative to
  this codebase, so the busiest code is bright in a quiet repository too.
- **A blue ring is unlanded work.** Someone is changing that symbol on a branch. A hollow blue
  dot exists only on a branch.
- **A line is a dependency.** Sparks run from changed code towards what uses it.

Select a dot to see everything within three steps that depends on it. Drag to move, scroll to
zoom, and drag the time strip or press **Replay** to watch the codebase as it was. Everything on
the map, the layout included, is the same for everyone looking at the same commits.

| Key | Does |
| --- | --- |
| `/` | Find a system, file or symbol |
| `f` | Fit everything |
| `o` | Focus on the selection, or stop |
| `h` | Only hot, on or off |
| `+` `-` | Zoom |
| `Space` | Replay or pause |
| `Esc` | Clear the selection |

With something selected, **Focus** hides everything except that, what uses it and what it uses. Select
one of the neighbours to move on from there. What is left moves together, and `Esc` brings everything
back to its place.

**Only hot** hides everything except the current work: the fewest symbols that together hold half
of the heat (but at least 20), and what they directly use. It follows the lens, the half-life and the time strip, so with
**Unlanded** it shows just the work in flight. What is left moves together here too, and what you select always
brings its direct neighbours along.

**Packages** adds third-party dependencies. **Other files** adds documents, configuration,
generated and vendored files, which are left out because they drown the rest. The map
draws up to 50,000 nodes. In a larger codebase, the most recently changed and the most used code get a
dot, and the rest is counted in its file: its heat and its links are drawn there, and the legend says
how much that is. Every other page, search and the panel always cover everything.

**Show source** in the panel shows the code as it is on trunk, with its heat along the edge. Drag the
edge of the panel to make it wider.

The map needs WebGL 2. The other pages do not.

## Hot, Branches and Flow

- **Hot** is the ranking as a table, by symbol, file or directory.
- **Branches** lists unlanded work and where it overlaps.
- **Flow** has throughput, cycle time, reverts, growth, and files that change together.

## Static export

```sh
cgraph export ./site-dir
```

writes the same interface as static files, with the data in them. It needs a web server but no cgraph. It answers for a half-life of 14 days, and has no
source view. An export contains symbol names, commit
subjects and author names, but no source code and no email addresses.

## Access

The server listens on `127.0.0.1`. Every route is a `GET` and the index is opened read-only, so
nothing sent to it can change anything. It also refuses requests for unfamiliar host names, which
stops a web page elsewhere from reading it through your browser. To serve others, put it behind
something that checks who they are:

```sh
cgraph serve --host 0.0.0.0 --allow-host cgraph.internal.example
```

The live page can show source code. There is no login.
