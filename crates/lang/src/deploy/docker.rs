//! What a Dockerfile puts into its image.

use super::shell::{Dialect, Vars, assignments, commands, expand, logical_lines, words};
use super::{HOLE, is_known};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dockerfile {
    /// Image under the final stage, when that is not another stage.
    pub base: Option<String>,
    /// Paths copied from the build context, in any stage.
    pub copies: Vec<String>,
    /// Something is copied whose name depends on how the image is built.
    pub copies_unknown: bool,
    pub targets: Vec<Target>,
    /// Something is built whose name depends on how the image is built.
    pub targets_unknown: bool,
    /// The program the container starts, by path or name.
    pub entry: Option<String>,
}

/// Something a `RUN` line builds from source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub line: usize,
    pub kind: TargetKind,
    /// File name of what it makes, when the command says.
    pub output: Option<String>,
    /// Where in the build context that is, going by what was copied where. The likeliest
    /// first; empty when it was never copied from there. For a name, where the command runs.
    pub from: Vec<String>,
}

/// Which parts of the build context are where in a stage.
#[derive(Clone, Default)]
struct Stage {
    name: String,
    base: Option<String>,
    cwd: String,
    /// `(place in the image, path in the context)`
    copied: Vec<(String, String)>,
}

/// What one stage adds to the image, if the image needs that stage.
#[derive(Default)]
struct Part {
    /// The stage it continues.
    on: Option<usize>,
    /// Stages it takes files from.
    takes: Vec<usize>,
    copies: Vec<String>,
    copies_unknown: bool,
    targets: Vec<Target>,
    targets_unknown: bool,
    /// `ENTRYPOINT` and `CMD`.
    starts: (Vec<String>, Vec<String>),
}

fn absolute(cwd: &str, path: &str) -> String {
    let path = path.trim_start_matches("file://");
    let (from, path) =
        if path.starts_with('/') { ("", path.trim_start_matches('/')) } else { (cwd, path) };
    super::join(from, path).unwrap_or_default()
}

/// The rest of `path` below `dir`.
fn below<'a>(path: &'a str, dir: &str) -> Option<&'a str> {
    if dir.is_empty() || path == dir {
        return Some(if dir.is_empty() { path } else { "" });
    }
    path.strip_prefix(dir)?.strip_prefix('/')
}

fn slash(dir: &str, rest: &str) -> String {
    match (dir.is_empty(), rest.is_empty()) {
        (true, _) => rest.to_string(),
        (_, true) => dir.to_string(),
        _ => format!("{dir}/{rest}"),
    }
}

impl Stage {
    fn copy(&mut self, sources: &[String], to: &str) {
        let into = absolute(&self.cwd, to);
        for source in sources {
            // Going above the context is not possible; docker stops at its root.
            let source = source.trim_start_matches('/');
            let (dir, name) = source.trim_end_matches('/').rsplit_once('/').unwrap_or(("", source));
            let clean = |p: &str| super::join("", p).unwrap_or_default();
            let is_file =
                name.contains('.') && !matches!(name, "." | "..") && !source.ends_with('/');
            let onto_dir = to.ends_with('/') || matches!(to, "." | "..") || sources.len() > 1;
            self.copied.push(if name.contains('*') {
                (into.clone(), clean(dir))
            } else if is_file && onto_dir {
                (slash(&into, name), clean(source))
            } else {
                (into.clone(), clean(source))
            });
        }
    }

    fn copy_from(&mut self, other: &Stage, sources: &[String], to: &str) {
        let into = absolute(&self.cwd, to);
        for source in sources {
            let source = absolute("", source);
            for (at, path) in &other.copied {
                if let Some(rest) = below(at, &source) {
                    self.copied.push((slash(&into, rest), path.clone()));
                } else if let Some(rest) = below(&source, at) {
                    self.copied.push((into.clone(), slash(path, rest)));
                }
            }
        }
    }

    fn origins(&self, path: &str) -> Vec<String> {
        let mut found: Vec<(usize, String)> = Vec::new();
        for (at, source) in self.copied.iter().rev() {
            if let Some(rest) = below(path, at) {
                found.push((at.len(), slash(source, rest)));
            } else if let Some(rest) = below(at, path)
                && let Some(dir) = source.strip_suffix(rest)
            {
                // Files copied one at a time into the directory that is asked for.
                found.push((0, dir.trim_end_matches('/').to_string()));
            }
        }
        found.sort_by_key(|(len, _)| std::cmp::Reverse(*len));
        let mut out: Vec<String> = Vec::new();
        for (_, path) in found {
            if !out.contains(&path) {
                out.push(path);
            }
        }
        out.truncate(8);
        out
    }

    fn locate(&self, cwd: &str, mut target: Target) -> Target {
        let at = match &target.kind {
            TargetKind::Path(p) | TargetKind::Project(p) => p.trim_end_matches("/...").to_string(),
            TargetKind::Named(_) => ".".to_string(),
        };
        target.from = self.origins(&absolute(cwd, &at));
        target
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TargetKind {
    /// A directory or a project file, relative to where the command runs.
    Path(String),
    /// Whatever project is in this directory: `npm run build`, `pip install .`. Weaker than
    /// the others, since tools are installed the same way.
    Project(String),
    /// Something with this name: a Cargo binary, a makefile target.
    Named(String),
}

fn base_name(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or(path)
}

/// `args` are the build arguments, which win over defaults in the file. `stage` is where to
/// stop. Stages that the result does not need are not built, so they do not count.
pub fn parse(text: &str, args: &Vars, stage: Option<&str>) -> Dockerfile {
    let stage = stage.filter(|s| is_known(s)).map(str::to_ascii_lowercase);
    let mut out = Dockerfile::default();
    // What each stage adds, and the stages it needs.
    let mut parts = vec![Part::default()];
    let mut vars = args.clone();
    let mut stages: Vec<Stage> = Vec::new();
    let mut here = Stage::default();
    let (mut entrypoint, mut command): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    for (line, content) in logical_lines(text) {
        let content = content.trim();
        let Some((verb, rest)) = content.split_once(char::is_whitespace) else { continue };
        let rest = rest.trim();
        match verb.to_ascii_uppercase().as_str() {
            "ARG" | "ENV" => {
                for word in words(rest) {
                    if let Some((name, value)) = word.split_once('=') {
                        vars.entry(name.to_string()).or_insert(value.to_string());
                    }
                }
            }
            "FROM" => {
                let args: Vec<String> =
                    words(rest).into_iter().filter(|w| !w.starts_with("--")).collect();
                let Some(from) = args.first() else { continue };
                let from = expand(from, &vars, Dialect::Shell);
                if stage.is_some() && stage.as_ref() == Some(&here.name) {
                    break;
                }
                stages.push(std::mem::take(&mut here));
                let lower = from.to_ascii_lowercase();
                // A stage built on another inherits what it holds and starts.
                let mut part = Part::default();
                match stages.iter().position(|s| !s.name.is_empty() && s.name == lower) {
                    Some(earlier) => {
                        here = stages[earlier].clone();
                        part.on = Some(earlier);
                        (entrypoint, command) = parts[earlier].starts.clone();
                    }
                    None => {
                        here.base = Some(from);
                        entrypoint.clear();
                        command.clear();
                    }
                }
                here.name = args.get(2).map_or(String::new(), |n| n.to_ascii_lowercase());
                parts.push(part);
            }
            "WORKDIR" => {
                here.cwd =
                    absolute(&here.cwd, &expand(rest.trim_matches('"'), &vars, Dialect::Shell));
            }
            "COPY" | "ADD" => {
                let args = if rest.starts_with('[') { json_words(rest) } else { words(rest) };
                let paths: Vec<String> = args
                    .iter()
                    .filter(|a| !a.starts_with("--"))
                    .map(|a| expand(a, &vars, Dialect::Shell))
                    .collect();
                let Some((to, sources)) = paths.split_last() else { continue };
                let part = parts.last_mut().expect("one from the start");
                part.copies_unknown |= !args.iter().any(|a| a.starts_with("--from="))
                    && sources.iter().any(|s| !is_known(s));
                let sources: Vec<String> =
                    sources.iter().filter(|s| is_known(s) && !s.contains("://")).cloned().collect();
                let other = args.iter().find_map(|a| a.strip_prefix("--from="));
                if let Some(other) = other.map(str::to_ascii_lowercase) {
                    // The first entry of `stages` is what came before any `FROM`.
                    let numbered = other.parse::<usize>().ok().map(|n| n + 1);
                    let stage = stages.iter().position(|s| s.name == other).or(numbered);
                    if let Some(i) = stage.filter(|i| *i < stages.len()) {
                        here.copy_from(&stages[i], &sources, to);
                        part.takes.push(i);
                    }
                    continue;
                }
                here.copy(&sources, to);
                part.copies.extend(sources);
            }
            "RUN" => {
                let rest =
                    if rest.starts_with('[') { json_words(rest).join(" ") } else { rest.into() };
                let mut cwd = here.cwd.clone();
                let part = parts.last_mut().expect("one from the start");
                for mount in rest.split_whitespace().filter_map(|w| w.strip_prefix("--mount=")) {
                    let field = |keys: [&str; 3]| {
                        mount
                            .split(',')
                            .filter_map(|f| f.split_once('='))
                            .find(|(k, _)| keys.contains(k))
                    };
                    let foreign = field(["from", "", ""]);
                    let stage = foreign.and_then(|(_, f)| stages.iter().position(|s| s.name == f));
                    part.takes.extend(stage);
                    let foreign = foreign.is_some();
                    let bind = field(["type", "", ""]).is_none_or(|(_, t)| t == "bind");
                    if let (true, false, Some((_, to))) =
                        (bind, foreign, field(["target", "dst", "destination"]))
                    {
                        let source = field(["source", "src", ""]).map_or(".", |(_, s)| s);
                        let to = expand(to, &vars, Dialect::Shell);
                        here.copy(&[source.to_string()], &to);
                        part.copies.push(source.to_string());
                    }
                }
                for command in commands(&rest) {
                    let command: Vec<String> =
                        command.iter().map(|w| expand(w, &vars, Dialect::Shell)).collect();
                    if let [cd, to, ..] = command.as_slice()
                        && cd == "cd"
                    {
                        cwd = absolute(&cwd, to);
                    }
                    let found = targets(&command, line);
                    let tool = command.first().map_or("", |w| base_name(w));
                    part.targets_unknown |= found.is_empty()
                        && matches!(tool, "cargo" | "go" | "make" | "just")
                        && command.iter().any(|w| !w.starts_with('-') && *w == HOLE.to_string());
                    part.targets.extend(found.into_iter().map(|t| here.locate(&cwd, t)));
                }
            }
            "ENTRYPOINT" => {
                entrypoint = start(rest, &vars);
                command.clear();
            }
            "CMD" => command = start(rest, &vars),
            _ => {}
        }
        if let Some(part) = parts.last_mut() {
            part.starts = (entrypoint.clone(), command.clone());
        }
    }
    // Whether a stage is needed, and whether what it builds is what the image is for. What goes
    // into another build is not: a web page that a server embeds, or the packages it needs.
    let mut needed = vec![None; parts.len()];
    let mut waiting = vec![(parts.len() - 1, true, true)];
    while let Some((i, shipped, counts)) = waiting.pop() {
        if needed[i].is_some_and(|before| before || !counts) {
            continue;
        }
        needed[i] = Some(counts);
        let part = &parts[i];
        let builds = !part.targets.is_empty() || part.targets_unknown;
        waiting.extend(part.on.map(|on| (on, shipped, counts)));
        waiting.extend(part.takes.iter().map(|t| (*t, false, counts && (shipped || !builds))));
    }
    for (part, needed) in parts.into_iter().zip(needed) {
        let Some(counts) = needed else { continue };
        out.copies.extend(part.copies);
        out.copies_unknown |= part.copies_unknown;
        if counts {
            out.targets.extend(part.targets);
            out.targets_unknown |= part.targets_unknown;
        }
    }
    out.base = here.base.clone();
    let mut started = entrypoint;
    started.extend(command);
    out.entry = entry(&started);
    if let Some(script) = interpreted(&started) {
        let target = Target { line: 0, kind: TargetKind::Path(script), output: None, from: vec![] };
        out.targets.push(here.locate(&here.cwd, target));
    }
    out
}

fn json_words(text: &str) -> Vec<String> {
    let text = text.split_once(']').map_or(text, |(t, _)| t).trim_start_matches('[');
    text.split(',')
        .map(|w| w.trim().trim_matches('"').to_string())
        .filter(|w| !w.is_empty())
        .collect()
}

fn start(rest: &str, vars: &Vars) -> Vec<String> {
    let all = if rest.starts_with('[') { json_words(rest) } else { words(rest) };
    all.iter().map(|w| expand(w, vars, Dialect::Shell)).collect()
}

const WRAPPERS: [&str; 14] = [
    "sh",
    "bash",
    "/bin/sh",
    "/bin/bash",
    "-c",
    "exec",
    "tini",
    "/tini",
    "/sbin/tini",
    "/usr/bin/tini",
    "dumb-init",
    "/usr/bin/dumb-init",
    "--",
    "-g",
];

const INTERPRETERS: [&str; 12] = [
    "python", "python3", "node", "java", "ruby", "php", "dotnet", "npm", "yarn", "pnpm", "bun",
    "deno",
];

fn entry(words: &[String]) -> Option<String> {
    let first = words.iter().find(|w| !WRAPPERS.contains(&w.as_str()))?;
    let first = first.split_whitespace().next()?;
    (is_known(first) && !INTERPRETERS.contains(&base_name(first))).then(|| first.to_string())
}

/// `python -m pkg`, `node server.js`: the source that an interpreter starts.
fn interpreted(words: &[String]) -> Option<String> {
    let flat: Vec<&str> = words.iter().flat_map(|w| w.split_whitespace()).collect();
    let at = flat.iter().position(|w| INTERPRETERS.contains(&base_name(w)))?;
    let rest = &flat[at + 1..];
    if let Some(m) = rest.iter().position(|w| *w == "-m") {
        return rest.get(m + 1).map(|m| m.replace('.', "/"));
    }
    let script = rest.iter().find(|w| !w.starts_with('-'))?;
    let source = [".py", ".js", ".mjs", ".cjs", ".ts", ".rb", ".php"];
    source.iter().any(|e| script.ends_with(e)).then(|| script.to_string())
}

/// What one command builds.
fn targets(command: &[String], line: usize) -> Vec<Target> {
    // `CGO_ENABLED=0 go build …`
    let words: Vec<&str> = command
        .iter()
        .map(String::as_str)
        .skip_while(|w| {
            w.contains('=') || matches!(*w, "env" | "time" | "exec" | "set" | "if" | "then")
        })
        // `--mount=type=cache` comes before the command.
        .skip_while(|w| w.starts_with("--"))
        .skip_while(|w| w.contains('=') && !w.starts_with('-'))
        .collect();
    let Some((program, args)) = words.split_first() else { return Vec::new() };
    let value = |flags: &[&str]| -> Option<&str> {
        args.iter().enumerate().find_map(|(i, a)| {
            flags.iter().find_map(|f| match a.strip_prefix(f)? {
                "" => args.get(i + 1).copied(),
                rest => rest.strip_prefix('='),
            })
        })
    };
    let target = |kind, output: Option<&str>| Target {
        line,
        kind,
        output: output.filter(|o| is_known(o)).map(|o| base_name(o).to_string()),
        from: Vec::new(),
    };
    let known = |t: &&str| !t.contains(HOLE);
    let found: Vec<Target> = match (base_name(program), args.first().copied()) {
        ("go", Some("build" | "install")) => {
            let output = value(&["-o"]);
            let mut paths = Vec::new();
            let mut skip = false;
            for a in &args[1..] {
                if std::mem::take(&mut skip) {
                    continue;
                }
                if a.starts_with('-') {
                    let takes = [
                        "-o",
                        "-ldflags",
                        "-tags",
                        "-gcflags",
                        "-asmflags",
                        "-mod",
                        "-p",
                        "-C",
                        "-installsuffix",
                        "-buildmode",
                        "-modfile",
                        "-pkgdir",
                        "-toolexec",
                    ];
                    skip = takes.contains(a);
                } else if !a.is_empty() && !a.contains('@') && known(a) {
                    paths.push(*a);
                }
            }
            if paths.is_empty() && output.is_some() {
                paths.push(".");
            }
            paths.into_iter().map(|p| target(TargetKind::Path(p.to_string()), output)).collect()
        }
        ("cargo", Some("build" | "install" | "chef" | "auditable" | "zigbuild")) => {
            match value(&["--bin", "-p", "--package"]).or(value(&["--path"])) {
                Some(name) if known(&name) => {
                    vec![target(TargetKind::Named(base_name(name).to_string()), None)]
                }
                // `--bin $BIN` is something else than no name at all.
                Some(_) => vec![],
                None if args[0] == "build" => vec![target(TargetKind::Project(".".into()), None)],
                None => vec![],
            }
        }
        ("make" | "just" | "task", _) => args
            .iter()
            .filter(|a| !a.starts_with('-') && !a.contains('=') && known(a))
            .filter(|a| !matches!(**a, "build" | "all" | "clean" | "install" | "deps"))
            .map(|a| target(TargetKind::Named(base_name(a).to_string()), None))
            .collect(),
        ("dotnet", Some("publish" | "build")) => args[1..]
            .iter()
            .find(|a| a.ends_with("proj") && known(a))
            .map(|p| target(TargetKind::Path(p.to_string()), None))
            .into_iter()
            .collect(),
        ("npm" | "pnpm" | "yarn" | "bun", Some("run" | "ci" | "build" | "install"))
        | ("mvn" | "mvnw" | "gradle" | "gradlew" | "sbt", Some(_))
        | ("poetry" | "composer" | "bundle", Some("install"))
        | ("uv", Some("sync"))
        | ("mix", Some("release")) => vec![target(TargetKind::Project(".".into()), None)],
        ("pip" | "pip3" | "uv", Some("install" | "pip")) => args
            .iter()
            .filter(|a| a.starts_with('.') || a.ends_with(".txt"))
            .filter(|a| known(a))
            .map(|a| a.split('[').next().unwrap_or(a))
            .map(|a| target(TargetKind::Project(a.to_string()), None))
            .collect(),
        _ => vec![],
    };
    found
}

/// What a makefile target builds, following the targets it needs.
pub fn make_target(makefile: &str, target: &str) -> Vec<Target> {
    let mut vars = assignments(makefile, Dialect::Make);
    // Often set in a file that is included.
    for tool in ["go", "cargo", "make"] {
        vars.entry(tool.to_ascii_uppercase()).or_insert(tool.to_string());
    }
    let mut out = Vec::new();
    let mut waiting = vec![target.to_string()];
    let mut seen = Vec::new();
    while let Some(target) = waiting.pop() {
        if seen.contains(&target) || seen.len() > 40 {
            continue;
        }
        let mut inside = false;
        for (line, text) in logical_lines(makefile) {
            if !text.starts_with('\t') {
                if text.trim().is_empty() || text.starts_with('#') {
                    continue;
                }
                let rule = text.split_once(':').filter(|(_, needs)| !needs.starts_with('='));
                inside = rule.is_some_and(|(names, _)| {
                    expand(names, &vars, Dialect::Make).split_whitespace().any(|n| n == target)
                });
                if let Some((_, needs)) = rule.filter(|_| inside) {
                    let needs =
                        expand(needs.split('#').next().unwrap_or_default(), &vars, Dialect::Make);
                    waiting.extend(
                        needs.split_whitespace().filter(|n| is_known(n)).map(str::to_string),
                    );
                }
            } else if inside {
                // Expanded first: a variable can hold a whole command.
                let text = expand(&text.replace("$@", &target), &vars, Dialect::Make);
                for command in commands(text.trim_start_matches(['\t', '@', '-', ' '])) {
                    let found = targets(&command, line);
                    for t in &found {
                        if let TargetKind::Named(n) = &t.kind {
                            waiting.push(n.clone());
                        }
                    }
                    out.extend(found.into_iter().filter(|t| matches!(t.kind, TargetKind::Path(_))));
                }
            }
        }
        seen.push(target);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(p: &str) -> TargetKind {
        TargetKind::Path(p.into())
    }

    fn parse(text: &str) -> Dockerfile {
        super::parse(text, &Vars::new(), None)
    }

    #[test]
    fn arguments_and_mounts() {
        let text = "ARG BIN\nFROM r\nCOPY tool-$ARCH /t\nRUN cargo build --bin $BIN\n";
        let named = |args: &Vars| super::parse(text, args, None).targets.pop().map(|t| t.kind);
        assert_eq!(named(&Vars::new()), None);
        assert_eq!(
            named(&[("BIN".into(), "api".into())].into()),
            Some(TargetKind::Named("api".into()))
        );
        assert!(parse(text).copies_unknown);
        let t = "FROM g\nWORKDIR /s\nRUN --mount=type=bind,target=/s --mount=type=cache,target=/c make op\n";
        let t = parse(t).targets.pop().unwrap();
        assert_eq!((t.kind, t.from), (TargetKind::Named("op".into()), vec![String::new()]));
    }

    #[test]
    fn go_image() {
        let d = parse(
            "ARG V=1.2\nFROM golang:${V} AS build\nCOPY go.mod go.sum ./\nCOPY . .\n\
             RUN --mount=type=cache,target=/x CGO_ENABLED=0 go build \\\n  -ldflags \"-s -w\" -o /bin/api ./cmd/api && go build -o /bin/tool ./cmd/tool\n\
             FROM scratch\nCOPY --from=build /bin/api /api\nENTRYPOINT [\"/api\", \"serve\"]\n",
        );
        assert_eq!(d.base.as_deref(), Some("scratch"));
        assert_eq!(d.copies, ["go.mod", "go.sum", "."]);
        let kinds: Vec<_> =
            d.targets.iter().map(|t| (t.kind.clone(), t.output.as_deref())).collect();
        assert_eq!(kinds, [(path("./cmd/api"), Some("api")), (path("./cmd/tool"), Some("tool"))]);
        assert_eq!(d.targets[0].from, ["cmd/api"]);
        assert_eq!(d.entry.as_deref(), Some("/api"));
    }

    #[test]
    fn other_builders() {
        let one = |run: &str| parse(&format!("FROM x\nRUN {run}\n")).targets.pop().map(|t| t.kind);
        assert_eq!(one("cargo build --release --bin api"), Some(TargetKind::Named("api".into())));
        assert_eq!(one("make clean && make X=1 loki"), Some(TargetKind::Named("loki".into())));
        assert_eq!(one("dotnet publish src/Cart.csproj -c Release"), Some(path("src/Cart.csproj")));
        assert_eq!(one("go build -o ${OUT} ."), Some(path(".")));
        assert_eq!(one("go install github.com/x/y@v1"), None);
        assert_eq!(one("apt-get install -y make"), None);
    }

    #[test]
    fn copied_paths_lead_back() {
        let last = |text: &str| parse(text).targets.pop().unwrap().from;
        // One file at a time.
        let go = "FROM go\nWORKDIR /app/\nCOPY ./svc/api/go.mod go.mod\nCOPY ./svc/api/main.go main.go\n\
                  FROM go\nWORKDIR /app\nCOPY svc/api/main.go main.go\nRUN go build -o x .\n";
        assert_eq!(last(go), ["svc/api"]);
        let net = "FROM a AS base\nWORKDIR /s\nCOPY ./cart/ ./\nFROM base\nRUN dotnet publish ./src/c.csproj\n";
        assert_eq!(last(net), ["cart/src/c.csproj"]);
        // Through a stage.
        let node = "FROM n AS b\nWORKDIR /s\nCOPY . .\nFROM n\nCOPY --from=b /s/web/server /srv\nWORKDIR /srv\nCMD node dist/x.js\n";
        assert_eq!(last(node), ["web/server/dist/x.js"]);
        let cd = "FROM n\nCOPY web /w\nRUN cd /w && npm run build\n";
        assert_eq!(last(cd), ["web"]);
        // Fetched, not copied.
        assert!(last("FROM go\nRUN git clone x /x && cd /x && go build ./cmd/x\n").is_empty());
    }

    #[test]
    fn makefile_targets() {
        let make = "CMD ?= ./cmd\nall: x\napi-all: clean api\nclean:\n\trm x\n\
                    api: gen\n\t@CGO_ENABLED=0 GOOS=$(OS) go build -o bin/$(N) $(CMD)\ngen: api-all\n";
        let kinds: Vec<_> = make_target(make, "api-all").into_iter().map(|t| t.kind).collect();
        assert_eq!(kinds, [path("./cmd")]);
        assert!(make_target(make, "clean").is_empty());
    }

    #[test]
    fn stages_that_are_not_needed_do_not_count() {
        let text = "FROM go AS a\nRUN go build ./a\nFROM go AS lint\nCOPY lint .\nRUN go build ./lint\n\
                    FROM x AS b\nCOPY --from=a /a /a\nCMD [\"/a\"]\nFROM x\nCMD [\"/z\"]\n";
        let built = |stage| {
            let d = super::parse(text, &Vars::new(), stage);
            let kinds: Vec<TargetKind> = d.targets.into_iter().map(|t| t.kind).collect();
            (kinds, d.copies, d.entry)
        };
        assert_eq!(built(Some("b")), (vec![path("./a")], vec![], Some("/a".into())));
        assert_eq!(built(None), (vec![], vec![], Some("/z".into())));
        assert_eq!(built(Some("lint")).0, [path("./lint")]);
    }

    #[test]
    fn what_goes_into_another_build_is_not_what_the_image_is_for() {
        let kinds = |text: &str| -> Vec<TargetKind> {
            parse(text).targets.into_iter().map(|t| t.kind).collect()
        };
        let page = "FROM n AS ui\nCOPY ui .\nRUN npm run build\nFROM go AS b\nCOPY . .\n\
                    COPY --from=ui /dist ui/dist\n";
        let image = "FROM x\nCOPY --from=b /b /b\n";
        assert_eq!(kinds(&format!("{page}RUN go build ./cmd\n{image}")), [path("./cmd")]);
        // Here the stage between them only puts things together.
        assert_eq!(kinds(&format!("{page}{image}")).len(), 1);
        // And here the page is served next to the program.
        let both = format!("{page}RUN go build ./cmd\n{image}COPY --from=ui /dist /srv\n");
        assert_eq!(kinds(&both).len(), 2);
    }

    #[test]
    fn interpreters() {
        let d = parse("FROM python AS a\nCMD [\"python\", \"-m\", \"svc.main\"]\nFROM a\n");
        assert_eq!((d.base.as_deref(), d.entry), (Some("python"), None));
        assert_eq!(d.targets[0].kind, path("svc/main"));
        let d = parse("FROM node\nENTRYPOINT [\"tini\", \"--\"]\nCMD [\"node\", \"server.js\"]\n");
        assert_eq!(d.targets[0].kind, path("server.js"));
        assert_eq!(
            parse("FROM x\nCMD exec /app/run --port 1\n").entry.as_deref(),
            Some("/app/run")
        );
    }
}
