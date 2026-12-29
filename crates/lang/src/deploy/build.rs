//! Which file builds which image, from the places that say so.

use super::shell::{Dialect, Vars, assignments, commands, expand, logical_lines};
use super::yaml::Node;
use super::{HOLE, is_known};

/// One statement that some image is built from some directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Build {
    /// Names it gets, with holes.
    pub names: Vec<String>,
    /// As written, relative to somewhere.
    pub dockerfile: Option<String>,
    pub context: Option<String>,
    /// Docker finds the file relative to the working directory; Compose and Skaffold find it
    /// relative to the context.
    pub in_context: bool,
    /// Build arguments, which can decide what one Dockerfile builds.
    pub args: Vars,
    /// The stage to stop at; the last one when it is not given.
    pub stage: Option<String>,
    /// No Dockerfile: a tool such as Jib packs the project that is the context.
    pub packed: bool,
    /// For whoever has this very file, and not published.
    pub local: bool,
    pub line: usize,
}

/// `NAME=value` pairs.
fn pairs<'a>(texts: impl Iterator<Item = &'a str>) -> Vars {
    texts
        .filter_map(|t| t.trim().split_once('='))
        .filter(|(_, v)| is_known(v))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

const TOOLS: [&str; 5] = ["docker", "podman", "buildah", "nerdctl", "depot"];

/// The same as a map or as a list of pairs.
fn vars_of(node: Option<&Node>, expand: &dyn Fn(&str) -> String) -> Vars {
    let Some(node) = node else { return Vars::new() };
    let listed: Vec<String> = node.items().iter().filter_map(Node::text).map(expand).collect();
    let mapped = node.entries().iter().filter_map(|(k, v)| Some((k.clone(), expand(v.text()?))));
    let mut out = pairs(listed.iter().map(String::as_str));
    out.extend(mapped.filter(|(_, v)| is_known(v)));
    out
}

/// `docker build` and Kaniko in a list of words.
fn command(words: &[String], line: usize) -> Option<Build> {
    let mut build = Build {
        names: vec![],
        dockerfile: None,
        context: None,
        in_context: false,
        args: Vars::new(),
        stage: None,
        packed: false,
        local: false,
        line,
    };
    let kaniko = |w: &String| w.starts_with("--destination=");
    if words.iter().any(kaniko) {
        for w in words {
            if let Some((flag, value)) = w.split_once('=') {
                match flag {
                    "--destination" => build.names.push(value.to_string()),
                    "--dockerfile" => build.dockerfile = Some(value.to_string()),
                    "--context" => build.context = Some(value.trim_start_matches("dir://").into()),
                    _ => {}
                }
            }
        }
        return Some(build);
    }
    let at = words.iter().position(|w| TOOLS.contains(&w.trim_start_matches('@')))?;
    let verb = words[at + 1..].iter().position(|w| matches!(w.as_str(), "build" | "bud"))?;
    if verb > 3 || words[at + 1..].first().is_some_and(|w| w == "compose") {
        return None;
    }
    let mut args = words[at + verb + 2..].iter();
    let mut hidden = false;
    while let Some(arg) = args.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with('-') => (f, Some(v.to_string())),
            _ => (arg.as_str(), None),
        };
        match flag {
            "-t" | "--tag" => build.names.extend(inline.or_else(|| args.next().cloned())),
            "-f" | "--file" => build.dockerfile = inline.or_else(|| args.next().cloned()),
            "--build-arg" => {
                let arg = inline.or_else(|| args.next().cloned());
                build.args.extend(pairs(arg.iter().map(String::as_str)));
            }
            "--target" => build.stage = inline.or_else(|| args.next().cloned()),
            "--platform" | "--label" | "--cache-from" | "--cache-to" | "--output" | "-o"
            | "--progress" | "--secret" | "--ssh" | "--network" | "--builder" | "--iidfile"
            | "--add-host" | "--build-context" | "--metadata-file" | "--annotation" => {
                if inline.is_none() {
                    args.next();
                }
            }
            ">" | ">>" | "2>" | "<" => drop(args.next()),
            f if f.starts_with('-') => {}
            // A variable full of flags, which may name the Dockerfile.
            f if f.chars().all(|c| c == HOLE) => hidden = true,
            f if f.starts_with(['>', '<', '2']) => {}
            _ => build.context = Some(arg.clone()),
        }
    }
    if hidden && build.dockerfile.is_none() {
        build.dockerfile = Some(HOLE.to_string());
    }
    let empty = build.names.is_empty() && build.dockerfile.is_none() && build.context.is_none();
    (!empty).then_some(build)
}

/// Builds in a shell script or a makefile. `vars` adds to what the text itself assigns.
pub fn script(text: &str, dialect: Dialect, vars: &Vars) -> Vec<Build> {
    let mut all = assignments(text, dialect);
    for (k, v) in vars {
        all.insert(k.clone(), v.clone());
    }
    let mut out = Vec::new();
    // Where a script is by now. Each line of a makefile starts afresh.
    let mut place: Option<String> = None;
    for (line, content) in logical_lines(text) {
        let content = content.trim_start_matches(['\t', ' ', '@', '-']);
        let moves = dialect == Dialect::Shell && content.starts_with("cd ");
        // Everything else about a script is irrelevant, and scripts can be long.
        let lower = content.to_ascii_lowercase();
        if !moves && !["build", "bud", "image", "--destination"].iter().any(|w| lower.contains(w)) {
            continue;
        }
        let mut dir = place.clone();
        for words in commands(content) {
            let words: Vec<String> = words
                .iter()
                .flat_map(|w| {
                    let known = expand(w, &all, dialect);
                    // `$(BUILD) -t x`, where the variable holds a whole command.
                    if w.starts_with('$') && known.contains(' ') {
                        super::shell::words(&known)
                    } else {
                        vec![known]
                    }
                })
                .collect();
            if let [cd, to, ..] = words.as_slice()
                && cd.trim_start_matches('(') == "cd"
            {
                // `cd "$ROOT"` could be anywhere, and most often means the root.
                dir = match &dir {
                    Some(dir) if is_known(to) => super::join(dir, to),
                    _ => Some(to.clone()).filter(|to| is_known(to) && !to.starts_with('/')),
                };
            } else if let Some(mut b) = command(&words, line) {
                if let Some(dir) = &dir {
                    let within = |p: Option<String>| p.and_then(|p| super::join(dir, &p));
                    b.context = within(b.context);
                    b.dockerfile = within(b.dockerfile);
                }
                out.push(b);
            }
        }
        if moves {
            place = dir;
        }
    }
    out
}

/// `${{ expression }}` in GitHub Actions.
fn actions(text: &str, vars: &Vars) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find("${{") {
        out.push_str(&rest[..open]);
        let Some(close) = rest[open..].find("}}").map(|i| open + i) else {
            out.push(HOLE);
            return out;
        };
        out.push_str(&expression(rest[open + 3..close].trim(), vars));
        rest = &rest[close + 2..];
    }
    out + rest
}

fn expression(text: &str, vars: &Vars) -> String {
    if text.contains("&&") || text.contains("==") {
        return HOLE.to_string();
    }
    text.split("||")
        .map(str::trim)
        .find_map(|term| {
            let quoted = term.strip_prefix('\'').and_then(|t| t.strip_suffix('\''));
            let value = quoted.map(str::to_string).or_else(|| vars.get(term).cloned())?;
            (!value.is_empty()).then_some(value)
        })
        .unwrap_or(HOLE.to_string())
}

fn scope(vars: &mut Vars, prefix: &str, node: Option<&Node>) {
    for (key, value) in node.map_or(&[][..], Node::entries) {
        if let Some(text) = value.text() {
            let value = actions(text, vars);
            vars.insert(format!("{prefix}{key}"), value);
        }
    }
}

/// A matrix often pairs each image's name with its Dockerfile, whatever the steps then do.
fn listed_images(node: Option<&Node>, builds: &mut Vec<Build>) {
    let Some(node) = node else { return };
    let text = |keys: &[&str]| keys.iter().find_map(|k| node.text_at(k)).map(str::to_string);
    if let Some(file) = text(&["dockerfile", "file", "docker_file", "Dockerfile"])
        && let Some(name) = text(&["image", "name", "image_name", "image-name", "repository"])
        && file.to_ascii_lowercase().contains("dockerfile")
    {
        builds.push(Build {
            names: vec![name],
            dockerfile: Some(file),
            context: text(&["context", "path"]),
            in_context: false,
            args: Vars::new(),
            stage: text(&["target"]),
            packed: false,
            local: false,
            line: node.line(),
        });
    }
    node.entries().iter().for_each(|(_, v)| listed_images(Some(v), builds));
    node.items().iter().for_each(|v| listed_images(Some(v), builds));
}

const MAX_CELLS: usize = 200;

/// Each combination a job's matrix makes, as variables.
fn matrix(job: &Node, vars: &Vars) -> Vec<Vars> {
    let mut cells = vec![vars.clone()];
    let Some(matrix) = job.at("strategy.matrix") else { return cells };
    let fill = |cell: &mut Vars, key: &str, value: &Node| match value {
        Node::Map(..) => scope(cell, &format!("matrix.{key}."), Some(value)),
        _ => drop(value.text().map(|t| cell.insert(format!("matrix.{key}"), t.to_string()))),
    };
    for (key, values) in matrix.entries() {
        if matches!(key.as_str(), "include" | "exclude") || values.items().is_empty() {
            continue;
        }
        cells = cells
            .iter()
            .flat_map(|cell| {
                values.items().iter().map(move |v| {
                    let mut cell = cell.clone();
                    fill(&mut cell, key, v);
                    cell
                })
            })
            .take(MAX_CELLS)
            .collect();
    }
    let included = matrix.get("include").map_or(&[][..], Node::items);
    if included.is_empty() {
        return cells;
    }
    let mut out = Vec::new();
    for cell in &cells {
        for extra in included.iter().take(MAX_CELLS) {
            let mut cell = cell.clone();
            for (key, value) in extra.entries() {
                fill(&mut cell, key, value);
            }
            out.push(cell);
        }
    }
    out.truncate(MAX_CELLS);
    out
}

/// A reusable workflow or local action that a job or step calls, and with what.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub path: String,
    pub inputs: Vars,
}

/// Builds in a GitHub workflow or composite action, for one set of `inputs`.
pub fn workflow(doc: &Node, inputs: &Vars) -> (Vec<Build>, Vec<Call>) {
    let (mut builds, mut calls) = (Vec::new(), Vec::new());
    let mut vars = Vars::new();
    for at in ["on.workflow_call.inputs", "on.workflow_dispatch.inputs", "inputs"] {
        for (name, input) in doc.at(at).map_or(&[][..], Node::entries) {
            if let Some(default) = input.text_at("default") {
                vars.insert(format!("inputs.{name}"), default.to_string());
            }
        }
    }
    vars.extend(inputs.clone());
    scope(&mut vars, "env.", doc.get("env"));
    if let Some(steps) = doc.at("runs.steps") {
        self::steps(steps, vars.clone(), &mut builds, &mut calls);
    }
    for (_, job) in doc.get("jobs").map_or(&[][..], Node::entries) {
        listed_images(job.at("strategy.matrix"), &mut builds);
        for mut cell in matrix(job, &vars) {
            scope(&mut cell, "env.", job.get("env"));
            if let Some(path) = job.text_at("uses") {
                call(path, job.get("with"), &cell, &mut calls);
            }
            if let Some(steps) = job.get("steps") {
                self::steps(steps, cell, &mut builds, &mut calls);
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    builds.retain(|b| seen.insert(format!("{b:?}")));
    (builds, calls)
}

fn call(path: &str, with: Option<&Node>, vars: &Vars, calls: &mut Vec<Call>) {
    let Some(path) = path.strip_prefix("./") else { return };
    let mut inputs = Vars::new();
    for (key, value) in with.map_or(&[][..], Node::entries) {
        if let Some(text) = value.text() {
            inputs.insert(format!("inputs.{key}"), actions(text, vars));
        }
    }
    let call = Call { path: path.to_string(), inputs };
    if !calls.contains(&call) {
        calls.push(call);
    }
}

fn steps(steps: &Node, mut vars: Vars, builds: &mut Vec<Build>, calls: &mut Vec<Call>) {
    for step in steps.items() {
        let mut vars_here = vars.clone();
        scope(&mut vars_here, "env.", step.get("env"));
        let with = |key: &str| {
            step.get("with")?.text_at(key).map(|t| actions(t, &vars_here)).filter(|t| !t.is_empty())
        };
        let action = step.text_at("uses").unwrap_or_default();
        if action.contains("build-push-action") || action.contains("kaniko") {
            let tags = [with("tags"), with("images"), with("image"), with("destination")];
            let outputs = with("outputs").unwrap_or_default();
            let named = outputs.split(',').filter_map(|p| p.strip_prefix("name="));
            let mut names: Vec<String> = tags
                .iter()
                .flatten()
                .flat_map(|t| t.split([',', '\n']))
                .chain(named)
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
                .collect();
            names.dedup();
            builds.push(Build {
                names,
                dockerfile: with("file").or_else(|| with("dockerfile")),
                context: Some(with("context").unwrap_or_else(|| ".".into())),
                in_context: false,
                args: pairs(with("build-args").unwrap_or_default().lines()),
                stage: with("target").filter(|t| !t.is_empty()),
                packed: false,
                local: false,
                line: step.line(),
            });
        } else if action.contains("metadata-action") {
            // Its output is what the next step tags with.
            if let (Some(id), Some(images)) = (step.text_at("id"), with("images")) {
                let images = images.lines().map(str::trim).collect::<Vec<_>>().join(",");
                vars.insert(format!("steps.{id}.outputs.tags"), images);
            }
        } else if !action.is_empty() {
            call(action, step.get("with"), &vars_here, calls);
        }
        let Some(run) = step.text_at("run") else { continue };
        let run = actions(run, &vars_here);
        let env: Vars = vars_here
            .iter()
            .filter_map(|(k, v)| Some((k.strip_prefix("env.")?.to_string(), v.clone())))
            .collect();
        let mut found = script(&run, Dialect::Shell, &env);
        if let Some(dir) = step.text_at("working-directory") {
            let dir = actions(dir, &vars_here);
            for b in &mut found {
                b.context = b.context.take().and_then(|c| super::join(&dir, &c));
                b.dockerfile = b.dockerfile.take().and_then(|d| super::join(&dir, &d));
            }
        }
        for b in &mut found {
            b.line = step.line();
        }
        builds.extend(found);
        outputs(&run, step.text_at("id"), &env, &mut vars);
    }
}

/// `echo "name=value" >> $GITHUB_OUTPUT`, and the same for `$GITHUB_ENV`.
fn outputs(run: &str, id: Option<&str>, env: &Vars, vars: &mut Vars) {
    let mut local = assignments(run, Dialect::Shell);
    local.extend(env.clone());
    for (_, line) in logical_lines(run) {
        let Some(rest) = line.trim().strip_prefix("echo ") else { continue };
        let to_env = rest.contains("GITHUB_ENV");
        if !to_env && !rest.contains("GITHUB_OUTPUT") {
            continue;
        }
        let Some(word) = super::shell::words(rest).into_iter().next() else { continue };
        let Some((name, value)) = word.split_once('=') else { continue };
        let value = expand(value, &local, Dialect::Shell);
        match id {
            _ if to_env => drop(vars.insert(format!("env.{name}"), value)),
            Some(id) => drop(vars.insert(format!("steps.{id}.outputs.{name}"), value)),
            None => {}
        }
    }
}

pub fn skaffold(doc: &Node) -> Vec<Build> {
    let mut out = Vec::new();
    let profiles = doc.get("profiles").map_or(&[][..], Node::items);
    for place in std::iter::once(doc).chain(profiles) {
        for a in place.at("build.artifacts").map_or(&[][..], Node::items) {
            let Some(image) = a.text_at("image") else { continue };
            let context = a.text_at("context").unwrap_or(".");
            // Builders that need no Dockerfile. Jib may name a module below the context.
            let project = match a.text_at("jib.project") {
                Some(p) => Some(p.trim_start_matches(':').replace(':', "/")),
                None => a.get("jib").or(a.get("buildpacks")).or(a.get("ko")).map(|_| ".".into()),
            };
            let context = match &project {
                Some(p) => format!("{context}/{p}"),
                None => context.to_string(),
            };
            out.push(Build {
                names: vec![image.to_string()],
                dockerfile: a.text_at("docker.dockerfile").map(str::to_string),
                context: Some(context),
                in_context: true,
                args: vars_of(a.at("docker.buildArgs"), &|t| t.to_string()),
                stage: a.text_at("docker.target").map(str::to_string),
                packed: project.is_some(),
                local: false,
                line: a.line(),
            });
        }
    }
    out
}

pub fn compose(doc: &Node, vars: &Vars) -> Vec<Build> {
    let expand = |t: &str| expand(t, vars, Dialect::Shell);
    let mut out = Vec::new();
    for (name, service) in doc.get("services").map_or(&[][..], Node::entries) {
        let Some(build) = service.get("build") else { continue };
        let context = build.text().or(build.text_at("context")).unwrap_or(".");
        let image = service.text_at("image").map(expand);
        out.push(Build {
            names: vec![image.unwrap_or_else(|| name.clone())],
            dockerfile: build.text_at("dockerfile").map(expand),
            context: Some(expand(context)),
            in_context: true,
            args: vars_of(build.get("args"), &expand),
            stage: build.text_at("target").map(expand),
            packed: false,
            local: true,
            line: build.line(),
        });
    }
    out
}

/// Google Cloud Build, and anything else that lists a builder's arguments: Tekton, Argo.
pub fn listed(doc: &Node) -> Vec<Build> {
    let mut out = Vec::new();
    let mut vars = Vars::new();
    for (key, value) in doc.get("substitutions").map_or(&[][..], Node::entries) {
        vars.extend(value.text().map(|t| (key.clone(), t.to_string())));
    }
    listed_in(doc, &vars, &mut out);
    out
}

fn listed_in(node: &Node, vars: &Vars, out: &mut Vec<Build>) {
    if let Some(args) = node.get("args") {
        let mut words: Vec<String> = args
            .items()
            .iter()
            .filter_map(Node::text)
            .map(|t| expand(t, vars, Dialect::Shell))
            .collect();
        let tool = node.text_at("name").or(node.text_at("image")).unwrap_or_default();
        if tool.contains("/docker") && !words.iter().any(|w| w == "docker") {
            words.insert(0, "docker".into());
        }
        match words.iter().find(|w| w.contains('\n') || w.contains("docker build")) {
            Some(text) => out.extend(script(text, Dialect::Shell, vars)),
            None => out.extend(command(&words, node.line())),
        }
    }
    node.entries().iter().for_each(|(_, v)| listed_in(v, vars, out));
    node.items().iter().for_each(|v| listed_in(v, vars, out));
}

impl Build {
    pub fn is_useful(&self) -> bool {
        self.dockerfile.as_deref().is_some_and(is_known)
            || self.context.as_deref().is_some_and(is_known)
    }
}

#[cfg(test)]
mod tests {
    use super::super::yaml::single;
    use super::*;

    fn brief(builds: &[Build]) -> Vec<String> {
        let show = |o: &Option<String>| o.clone().unwrap_or("-".into());
        builds
            .iter()
            .map(|b| format!("{} {} {}", b.names.join("+"), show(&b.dockerfile), show(&b.context)))
            .map(|s| s.replace(HOLE, "?"))
            .collect()
    }

    #[test]
    fn scripts_and_makefiles() {
        let make = "IMG ?= shop/api\nFLAGS := --rm --build-arg A=b\nBUILD = docker buildx build $(FLAGS)\n\
                    image:\n\t@$(BUILD) --load -t $(IMG):$(TAG) -f cmd/api/Dockerfile .\n\tdocker push $(IMG)\n";
        assert_eq!(
            brief(&script(make, Dialect::Make, &Vars::new())),
            ["shop/api:? cmd/api/Dockerfile ."]
        );
        let sh = "set -e\ncd web && docker build \\\n  --tag=\"$REG/web\" . > log\n";
        assert_eq!(brief(&script(sh, Dialect::Shell, &Vars::new())), ["?/web - web"]);
        let sh = "cd a/b\ncd ../c\ndocker build . -t x\ncd \"$ROOT\"\ndocker build -t y d\n";
        assert_eq!(brief(&script(sh, Dialect::Shell, &Vars::new())), ["x - a/c", "y - d"]);
        assert!(
            script("docker compose build\nnpm run build\n", Dialect::Shell, &Vars::new())
                .is_empty()
        );
    }

    #[test]
    fn github_workflow() {
        let doc = single(
            "env: {REG: ghcr.io/shop}\njobs:\n  build:\n    strategy:\n      matrix:\n        include:\n        - {image: api, file: api/Dockerfile}\n        - {image: web, file: web/Dockerfile}\n    steps:\n    - id: meta\n      uses: docker/metadata-action@v5\n      with: {images: \"${{ env.REG }}/${{ matrix.image }}\"}\n    - uses: docker/build-push-action@v6\n      with:\n        file: ${{ matrix.file }}\n        tags: ${{ steps.meta.outputs.tags }}\n  other:\n    uses: ./.github/workflows/b.yml\n    with: {name: x}\n",
        )
        .unwrap();
        let (builds, calls) = workflow(&doc, &Vars::new());
        assert_eq!(
            brief(&builds),
            [
                "api api/Dockerfile -",
                "web web/Dockerfile -",
                "ghcr.io/shop/api api/Dockerfile .",
                "ghcr.io/shop/web web/Dockerfile ."
            ]
        );
        assert_eq!(calls[0].path, ".github/workflows/b.yml");
        assert_eq!(calls[0].inputs["inputs.name"], "x");
    }

    #[test]
    fn github_run_steps() {
        let doc = single(
            "jobs:\n  a:\n    steps:\n    - id: v\n      env: {P: shop}\n      run: |\n        N=api\n        echo \"image=$P/$N\" >> $GITHUB_OUTPUT\n    - working-directory: svc\n      run: docker build -t ${{ steps.v.outputs.image }} .\n",
        )
        .unwrap();
        assert_eq!(brief(&workflow(&doc, &Vars::new()).0), ["shop/api - svc"]);
    }

    #[test]
    fn other_places() {
        let s = single("build:\n  artifacts:\n  - image: cart\n    context: src/cart\n    docker: {dockerfile: D}\n").unwrap();
        assert_eq!(brief(&skaffold(&s)), ["cart D src/cart"]);
        let c = single("services:\n  web:\n    build: ./web\n  db:\n    image: pg\n").unwrap();
        assert_eq!(brief(&compose(&c, &Vars::new())), ["web - ./web"]);
        let g = single("steps:\n- name: gcr.io/cloud-builders/docker\n  args: [build, -t, 'gcr.io/$PROJECT_ID/x', -f, x/Dockerfile, .]\n").unwrap();
        assert_eq!(brief(&listed(&g)), ["gcr.io/?/x x/Dockerfile ."]);
        let k = single("a:\n- args: ['--destination=r/x', '--context=dir://x']\n").unwrap();
        assert_eq!(brief(&listed(&k)), ["r/x - x"]);
    }
}
