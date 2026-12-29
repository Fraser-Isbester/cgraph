//! What a file is for, from its path and its first lines.

use crate::outline::looks_generated;
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Class {
    Code,
    Test,
    /// What runs where: Kubernetes, Helm, Kustomize, Compose, Terraform, Dockerfiles.
    Infra,
    /// Pipelines and build scripts.
    Ci,
    Config,
    Docs,
    /// Written by a program, lockfiles included.
    Generated,
    /// Somebody else's source, committed here.
    Vendored,
    /// Images, archives and other binaries.
    Asset,
    /// Nothing here knows. Reported, so that the gap shows.
    Unknown,
}

impl Class {
    pub const ALL: [Class; 10] = [
        Class::Code,
        Class::Test,
        Class::Infra,
        Class::Ci,
        Class::Config,
        Class::Docs,
        Class::Generated,
        Class::Vendored,
        Class::Asset,
        Class::Unknown,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Class::Code => "code",
            Class::Test => "test",
            Class::Infra => "infra",
            Class::Ci => "ci",
            Class::Config => "config",
            Class::Docs => "docs",
            Class::Generated => "generated",
            Class::Vendored => "vendored",
            Class::Asset => "asset",
            Class::Unknown => "unknown",
        }
    }
}

pub fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

pub fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

fn extension(name: &str) -> &str {
    name.rsplit_once('.').map_or("", |(_, e)| e)
}

/// Directories of `path`, outermost first, without the file itself.
fn dirs(path: &str) -> impl Iterator<Item = &str> {
    parent(path).split('/').filter(|d| !d.is_empty())
}

/// Programming language, for counting. Wider than the languages cgraph can outline.
pub fn language(path: &str) -> Option<&'static str> {
    Some(match extension(file_name(path)).to_ascii_lowercase().as_str() {
        "go" => "Go",
        "rs" => "Rust",
        "py" | "pyi" | "pyx" => "Python",
        "ipynb" => "Jupyter",
        "ts" | "tsx" | "mts" | "cts" => "TypeScript",
        "js" | "jsx" | "mjs" | "cjs" => "JavaScript",
        "vue" => "Vue",
        "svelte" => "Svelte",
        "java" => "Java",
        "kt" | "kts" => "Kotlin",
        "scala" | "sbt" => "Scala",
        "groovy" | "gradle" => "Groovy",
        "clj" | "cljs" | "cljc" => "Clojure",
        "cs" => "C#",
        "fs" => "F#",
        "c" | "h" => "C",
        "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => "C++",
        "cu" | "cuh" => "CUDA",
        "swift" => "Swift",
        "m" | "mm" => "Objective-C",
        "rb" | "rake" => "Ruby",
        "php" => "PHP",
        "ex" | "exs" => "Elixir",
        "erl" | "hrl" => "Erlang",
        "hs" => "Haskell",
        "ml" | "mli" => "OCaml",
        "lua" => "Lua",
        "r" => "R",
        "jl" => "Julia",
        "dart" => "Dart",
        "zig" => "Zig",
        "pl" | "pm" => "Perl",
        "sh" | "bash" | "zsh" => "Shell",
        "ps1" => "PowerShell",
        "sql" => "SQL",
        "proto" => "Protobuf",
        "thrift" => "Thrift",
        "graphql" | "gql" => "GraphQL",
        "css" | "scss" | "sass" | "less" => "CSS",
        "html" | "htm" => "HTML",
        "bpf" => "BPF",
        "asm" | "s" => "Assembly",
        "sol" => "Solidity",
        "rego" => "Rego",
        "y" | "yy" => "Yacc",
        "nix" => "Nix",
        "star" | "bzl" => "Starlark",
        _ => return None,
    })
}

/// Whether files in a [`language`] use each other, so that not reading how leaves a gap.
pub fn has_modules(language: &str) -> bool {
    !matches!(
        language,
        "Jupyter" | "SQL" | "Shell" | "CSS" | "HTML" | "Protobuf" | "GraphQL" | "PowerShell"
    )
}

pub fn is_dockerfile(path: &str) -> bool {
    // `DockerfileWorker`, but not a word that goes on in lower case.
    if let Some(rest) = file_name(path).strip_prefix("Dockerfile")
        && rest.starts_with(|c: char| c.is_ascii_uppercase())
        && !rest.contains('.')
    {
        return true;
    }
    let name = file_name(path).to_ascii_lowercase();
    let stem = ["dockerfile", "containerfile"];
    stem.iter().any(|s| {
        name == *s
            || name.strip_prefix(s).is_some_and(|rest| {
                rest.starts_with(['.', '-', '_']) && !rest.ends_with(".dockerignore")
            })
            || name.strip_suffix(s).is_some_and(|rest| rest.ends_with(['.', '-', '_']))
    }) && !matches!(
        extension(&name),
        "md" | "sh" | "go" | "py" | "rs" | "ts" | "js" | "yaml" | "yml"
    )
}

pub fn is_compose(path: &str) -> bool {
    let name = file_name(path);
    is_yaml(path)
        && (name.starts_with("docker-compose")
            || name.starts_with("compose.")
            || name.starts_with("compose-"))
}

pub fn is_yaml(path: &str) -> bool {
    matches!(extension(file_name(path)), "yaml" | "yml")
}

pub fn is_makefile(path: &str) -> bool {
    let name = file_name(path);
    matches!(
        name,
        "Makefile"
            | "makefile"
            | "GNUmakefile"
            | "Justfile"
            | "justfile"
            | "Taskfile.yml"
            | "Taskfile.yaml"
    ) || extension(name) == "mk"
}

/// Pipeline definitions: files a CI system runs by itself.
pub fn is_pipeline(path: &str) -> bool {
    let name = file_name(path);
    let first = path.split('/').next().unwrap_or_default();
    path.contains(".github/workflows/")
        || path.contains(".github/actions/")
        || matches!(first, ".circleci" | ".buildkite" | ".tekton" | ".gitlab" | ".azure-pipelines")
        || matches!(
            name,
            ".gitlab-ci.yml"
                | ".travis.yml"
                | "azure-pipelines.yml"
                | ".drone.yml"
                | "bitbucket-pipelines.yml"
        )
        || name.starts_with("Jenkinsfile")
        || name.starts_with("cloudbuild") && is_yaml(path)
}

/// Code that exists to check, show or support other code. A program under one of these is
/// not a system of its own.
pub fn is_support_dir(dir: &str) -> bool {
    dir.split('/').any(|d| {
        is_test_dir(d)
            || matches!(
                d.to_ascii_lowercase().as_str(),
                "example"
                    | "examples"
                    | "_examples"
                    | "sample"
                    | "samples"
                    | "docs"
                    | "doc"
                    | "hack"
                    | "tools"
                    | "scripts"
                    | "benchmark"
                    | "benchmarks"
                    | "contrib"
                    | ".github"
                    | "tutorials"
            )
    })
}

fn is_test_dir(dir: &str) -> bool {
    let dir = dir.to_ascii_lowercase();
    // `shop_tests`, next to the package it tests.
    if dir.ends_with("_tests") || dir.ends_with("-tests") {
        return true;
    }
    matches!(
        dir.as_str(),
        "test"
            | "tests"
            | "testing"
            | "testdata"
            | "__tests__"
            | "e2e"
            | "fixtures"
            | "__mocks__"
            | "mocks"
            | "spec"
            | "test_data"
            | "test-data"
    )
}

fn is_vendored(path: &str) -> bool {
    dirs(path).any(|d| {
        matches!(
            d,
            "vendor"
                | "node_modules"
                | "third_party"
                | "third-party"
                | "thirdparty"
                | "bower_components"
                | "Pods"
                | "Godeps"
        )
    })
}

fn is_generated_name(name: &str) -> bool {
    matches!(
        name,
        "package-lock.json"
            | "yarn.lock"
            | "pnpm-lock.yaml"
            | "bun.lock"
            | "go.sum"
            | "go.work.sum"
            | "Cargo.lock"
            | "uv.lock"
            | "poetry.lock"
            | "Pipfile.lock"
            | "Gemfile.lock"
            | "composer.lock"
            | "mix.lock"
            | "Chart.lock"
            | "requirements.lock"
            | ".terraform.lock.hcl"
            | "gradle.lockfile"
            | "flake.lock"
    ) || [
        ".pb.go",
        ".pb.gw.go",
        "_pb2.py",
        "_pb2.pyi",
        "_pb2_grpc.py",
        ".pb.cc",
        ".pb.h",
        "_generated.go",
        ".gen.go",
        ".gen.ts",
        ".min.js",
        ".min.css",
        ".snap",
        ".js.map",
        ".css.map",
        "_pb.js",
        "_pb.ts",
        "_pb.d.ts",
    ]
    .iter()
    .any(|s| name.ends_with(s))
        || name.starts_with("zz_generated")
}

fn is_test_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    stem.ends_with("_test")
        || stem.ends_with("_spec")
        || stem.starts_with("test_") && name.ends_with(".py")
        || name.contains(".test.")
        || name.contains(".spec.")
        || (stem.ends_with("Test") || stem.ends_with("Tests"))
            && [".java", ".kt", ".cs", ".scala", ".swift", ".php"].iter().any(|e| name.ends_with(e))
        || name == "conftest.py"
}

/// Classify by path alone. `None` when the content has to decide.
fn by_path(path: &str) -> Option<Class> {
    let name = file_name(path);
    let lower = name.to_ascii_lowercase();
    if is_vendored(path) {
        return Some(Class::Vendored);
    }
    if is_generated_name(name) || dirs(path).any(|d| d == "__generated__") {
        return Some(Class::Generated);
    }
    if is_pipeline(path) || is_makefile(path) {
        return Some(Class::Ci);
    }
    if matches!(
        extension(&lower),
        "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "svg"
            | "ico"
            | "webp"
            | "avif"
            | "bmp"
            | "woff"
            | "woff2"
            | "ttf"
            | "otf"
            | "eot"
            | "pdf"
            | "zip"
            | "gz"
            | "tgz"
            | "tar"
            | "bz2"
            | "xz"
            | "zst"
            | "mp3"
            | "mp4"
            | "wav"
            | "webm"
            | "mov"
            | "jar"
            | "so"
            | "dll"
            | "exe"
            | "bin"
            | "wasm"
            | "drawio"
            | "psd"
            | "ai"
            | "sketch"
            | "sha256"
            | "parquet"
            | "pkl"
            | "npy"
            | "db"
            | "sqlite"
    ) {
        return Some(Class::Asset);
    }
    if is_dockerfile(path)
        || is_compose(path)
        || name == ".dockerignore"
        || matches!(extension(name), "tf" | "tfvars" | "hcl" | "bicep" | "nomad")
        || matches!(
            name,
            "Chart.yaml" | "helmfile.yaml" | "skaffold.yaml" | "Tiltfile" | ".helmignore"
        )
        || lower.starts_with("kustomization.y")
    {
        return Some(Class::Infra);
    }
    if matches!(extension(&lower), "md" | "mdx" | "rst" | "adoc" | "asciidoc")
        || matches!(
            lower.split('.').next().unwrap_or_default(),
            "license"
                | "licence"
                | "notice"
                | "copying"
                | "readme"
                | "changelog"
                | "authors"
                | "contributing"
                | "codeowners"
                | "owners"
                | "maintainers"
                | "contributors"
                | "patents"
        )
    {
        return Some(Class::Docs);
    }
    None
}

/// Classify a file. `head` is its content, or as much of it as was read; `None` for binary.
pub fn classify(path: &str, head: Option<&str>) -> Class {
    if let Some(class) = by_path(path) {
        return class;
    }
    let Some(head) = head else { return Class::Asset };
    if looks_generated(head) {
        return Class::Generated;
    }
    let (name, code) = (file_name(path), language(path));
    if is_test_name(name) || dirs(path).any(is_test_dir) {
        return Class::Test;
    }
    if is_yaml(path) && (is_kubernetes(head) || in_chart_templates(path))
        || in_chart_templates(path)
    {
        return Class::Infra;
    }
    let page = matches!(code, Some("HTML" | "CSS"));
    if page && dirs(path).any(|d| matches!(d, "docs" | "doc" | "website" | "site")) {
        return Class::Docs;
    }
    if code.is_some() {
        return Class::Code;
    }
    if head.starts_with("#!") {
        return Class::Code;
    }
    let lower = name.to_ascii_lowercase();
    if matches!(
        extension(&lower),
        "yaml"
            | "yml"
            | "json"
            | "jsonc"
            | "json5"
            | "jsonl"
            | "toml"
            | "ini"
            | "cfg"
            | "conf"
            | "env"
            | "properties"
            | "xml"
            | "csproj"
            | "sln"
            | "props"
            | "targets"
            | "mod"
            | "work"
            | "editorconfig"
            | "lock"
            | "cue"
            | "jsonnet"
            | "libsonnet"
            | "dhall"
            | "bazel"
            | "cmake"
            | "plist"
            | "csv"
            | "tsv"
            | "mustache"
            | "j2"
            | "gemspec"
            | "slnx"
            | "config"
            | "template"
            | "tmpl"
            | "tpl"
            | "in"
            | "gotmpl"
            | "alloy"
            | "river"
            | "rules"
            | "service"
    ) || name.starts_with('.')
        || matches!(
            name,
            "BUILD"
                | "WORKSPACE"
                | "Procfile"
                | "Gemfile"
                | "Pipfile"
                | "VERSION"
                | "PROJECT"
                | "Vagrantfile"
        )
        || lower.starts_with("requirements")
    {
        return Class::Config;
    }
    if lower.starts_with("license") {
        return Class::Docs;
    }
    if extension(&lower) == "txt" {
        return Class::Docs;
    }
    Class::Unknown
}

fn in_chart_templates(path: &str) -> bool {
    dirs(path).any(|d| d == "templates")
        && (path.ends_with(".tpl")
            || is_yaml(path)
                && dirs(path).any(|d| matches!(d, "charts" | "chart" | "helm" | "helm-chart")))
}

/// Both keys at the start of a line, as in every Kubernetes object.
fn is_kubernetes(text: &str) -> bool {
    let has = |key: &str| text.lines().any(|l| l.starts_with(key));
    has("apiVersion:") && has("kind:")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes() {
        use Class::*;
        for (path, text, class) in [
            ("cmd/api/main.go", "package main", Code),
            ("cmd/api/main_test.go", "package main", Test),
            ("tests/util.py", "x = 1", Test),
            ("vendor/x/y.go", "package y", Vendored),
            ("api/v1/x.pb.go", "package v1", Generated),
            ("api/client.go", "// Code generated by x. DO NOT EDIT.\npackage api", Generated),
            ("go.sum", "", Generated),
            (".github/workflows/ci.yml", "on: push", Ci),
            ("Makefile", "all:", Ci),
            ("deploy/api.yaml", "apiVersion: apps/v1\nkind: Deployment", Infra),
            ("charts/api/templates/deployment.yaml", "{{- if .x }}", Infra),
            ("deploy/values.yaml", "a: 1", Config),
            ("Dockerfile.dev", "FROM x", Infra),
            ("build/api.Dockerfile", "FROM x", Infra),
            ("docs/dockerfile-tips.md", "# hi", Docs),
            ("infra/main.tf", "", Infra),
            ("README", "", Docs),
            ("docs/report.html", "<p>", Docs),
            ("web/index.html", "<p>", Code),
            ("OWNERS", "", Docs),
            ("bin/run", "#!/bin/sh", Code),
            ("data/thing", "???", Unknown),
        ] {
            assert_eq!(classify(path, Some(text)), class, "{path}");
        }
        assert_eq!(classify("data/thing", None), Asset);
    }
}
