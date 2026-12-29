//! How software is built into images and run, as far as committed files say.
//!
//! * [`yaml`]: documents with line numbers, from untrusted text.
//! * [`helm`]: chart templates, filled in from the chart's own default values.
//! * [`shell`]: commands and variables in scripts, makefiles and `run:` steps.
//! * [`docker`]: what a Dockerfile puts in an image.
//! * [`image`]: image names, and whether two of them can be the same.
//! * [`build`]: which file builds which image.
//! * [`network`]: who a container is told to talk to.
//! * [`terraform`]: containers in Terraform, through variables and modules.
//! * [`workload`]: what runs, and from which images.
//!
//! None of these run anything or evaluate a template fully. Text that depends on something
//! outside git becomes a [`HOLE`], and a name with a hole in the wrong place is not a name.

pub mod build;
pub mod docker;
pub mod helm;
pub mod image;
pub mod network;
pub mod shell;
pub mod terraform;
pub mod workload;
pub mod yaml;

/// Stands for text that git does not determine. A private-use character, which YAML accepts
/// and nobody writes.
pub const HOLE: char = '\u{e000}';

pub fn is_known(text: &str) -> bool {
    !text.is_empty() && !text.contains(HOLE)
}

/// For showing to people.
pub fn show(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            HOLE if out.ends_with('…') => {}
            HOLE => out.push('…'),
            c => out.push(c),
        }
    }
    out
}

/// Join a relative path to a directory and resolve `.` and `..`. `None` when it leaves the
/// repository or is not a plain path.
pub fn join(dir: &str, path: &str) -> Option<String> {
    if path.contains(HOLE) || path.contains("://") || path.starts_with(['/', '~', '$']) {
        return None;
    }
    let mut parts: Vec<&str> = dir.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            p => parts.push(p),
        }
    }
    Some(parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use shell::{Dialect, Vars};

    /// Anyone's repository is input, so nothing in it may cause a panic or a hang. Pieces of
    /// valid files in the wrong places get further than random bytes do.
    #[test]
    fn mangled_files_are_survived() {
        let samples = [
            "{{- define \"a\" }}{{ include \"a\" . }}{{ end }}\n{{ range $k, $v := .Values.x }}\nimage: \"{{ $v.image | default (printf \"%s:%s\" $k .Chart.AppVersion) | quote }}\"\n{{ else }}{{ end }}\n",
            "apiVersion: v1\nkind: List\nitems:\n- &a {metadata: {name: x}, spec: {containers: [{name: c, image: *b}]}}\n- <<: *a\n---\n",
            "FROM --platform=$P golang:${V:-1} AS b\nWORKDIR /src\nCOPY --from=0 [\"a\", \"./b/*\"]\nRUN --mount=type=bind,target=. cd x && \\\n  go build -o /y ./cmd/${X} # é\nENTRYPOINT [\"sh\", \"-c\", \"/y\"]\n",
            "X ?= $(shell a) `b` ${Y:-$(Z)}\nall: b $(X)\n\t@cd a && docker build -t $@:$$V --target \"q -f x/Dockerfile ../.. \n",
            "on: push\njobs:\n  b:\n    strategy: {matrix: {include: [{image: a, file: Dockerfile}], x: [1, 2]}}\n    steps:\n    - {uses: docker/build-push-action@v6, with: {tags: \"${{ matrix.x || 'é' }}:${{ env.T }}\"}}\n",
            "services:\n  a: {extends: {service: b}, build: {context: ., args: [A=b]}}\n  b: {extends: a, image: \"${I:-x}:$T\"}\n",
        ];
        let mut state = 7u64;
        let mut random = |below: usize| {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040);
            (state >> 33) as usize % below.max(1)
        };
        for _ in 0..4_000 {
            let mut text = String::new();
            for _ in 0..1 + random(4) {
                let chars: Vec<char> = samples[random(samples.len())].chars().collect();
                let from = random(chars.len());
                text.extend(&chars[from..from + random(chars.len() - from + 1)]);
            }
            let none = Vars::new();
            docker::parse(&text, &none, Some("b"));
            docker::make_target(&text, "all");
            build::script(&text, Dialect::Make, &none);
            build::script(&text, Dialect::Shell, &none);
            let chart = helm::Chart::new(&text, &text, [text.as_str()].into_iter());
            let (plain, _) = yaml::documents(&text);
            let (filled, _) = yaml::remains(&chart.render(&text));
            for doc in plain.iter().chain(&filled) {
                workload::kubernetes(doc);
                network::config_maps(doc);
                network::endpoint(doc);
                let doc = workload::extended(doc, &|_| plain.first().cloned());
                workload::compose(&doc, &none);
                build::compose(&doc, &none);
                build::skaffold(&doc);
                build::listed(&doc);
                build::workflow(&doc, &none);
            }
            image::Name::parse(&text);
        }
    }
}
