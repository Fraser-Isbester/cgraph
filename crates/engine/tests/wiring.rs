//! What runs, followed back to code, in repositories built for the purpose.

mod common;

use cgraph_engine::survey::{read, sources};
use cgraph_engine::wiring::{Certainty, Link, Outcome, Wiring, wiring};
use common::*;

const MAIN: &str = "package main\n\nfunc main() {}\n";
const PY: &str = "print(1)\n";

fn look(tree: &[(&str, &str)]) -> Wiring {
    let s = Scratch::named("shop");
    let c = s.commit(&[], &files(tree), "init");
    s.branch("trunk", c);
    wiring(&read(&sources(&[s.path().to_path_buf()]).unwrap()).unwrap())
}

fn runs(image: &str) -> String {
    format!(
        "apiVersion: apps/v1\nkind: Deployment\nmetadata: {{name: d}}\nspec:\n  template:\n    \
         spec:\n      containers:\n      - name: c\n        image: {image}\n"
    )
}

fn only(w: &Wiring) -> &Link {
    assert_eq!(w.links.len(), 1, "{:#?}", w.links);
    &w.links[0]
}

fn brief(l: &Link) -> String {
    match &l.outcome {
        Outcome::Code { systems, certainty } => {
            let dirs: Vec<&str> =
                systems.iter().map(|s| s.split_once(':').map_or("", |(_, d)| d)).collect();
            let sure = if *certainty == Certainty::Declared { "declared" } else { "inferred" };
            format!("{sure} {}", dirs.join(" "))
        }
        Outcome::Wraps { base } => format!("wraps {base}"),
        Outcome::External => "external".into(),
        Outcome::Unresolved { reason } => format!("? {reason}"),
    }
}

/// The answer for one deployment of `image` in a repository that also holds `tree`.
fn answer(image: &str, tree: &[(&str, &str)]) -> String {
    let yaml = runs(image);
    let mut tree = tree.to_vec();
    tree.push(("k8s/d.yaml", &yaml));
    brief(only(&look(&tree)))
}

const GO: [(&str, &str); 3] = [
    ("go.mod", "module example.com/shop\n"),
    ("cmd/api/main.go", MAIN),
    ("cmd/worker/main.go", MAIN),
];

fn with(more: &[(&'static str, &'static str)]) -> Vec<(&'static str, &'static str)> {
    GO.iter().chain(more).copied().collect()
}

#[test]
fn a_workflow_and_a_dockerfile_lead_to_one_program() {
    let tree = with(&[
        (
            "build/api.Dockerfile",
            "FROM golang AS b\nWORKDIR /src\nCOPY . .\nRUN go build -o /api ./cmd/api\nFROM scratch\nCOPY --from=b /api /api\nENTRYPOINT [\"/api\"]\n",
        ),
        (
            ".github/workflows/b.yml",
            "jobs:\n  b:\n    steps:\n    - uses: docker/build-push-action@v6\n      with: {context: ., file: build/api.Dockerfile, tags: 'ghcr.io/shop/api:latest'}\n",
        ),
    ]);
    let yaml = runs("ghcr.io/shop/api:1.2");
    let mut all = tree.clone();
    all.push(("k8s/d.yaml", &yaml));
    let w = look(&all);
    let l = only(&w);
    assert_eq!(brief(l), "declared cmd/api");
    assert_eq!(l.defined, ["k8s/d.yaml:9"]);
    assert_eq!(l.steps[0], ".github/workflows/b.yml:4 builds ghcr.io/shop/api");
    assert_eq!(l.steps[1], "build/api.Dockerfile:4 builds cmd/api");
    // The same name somewhere else is not the same image.
    assert_eq!(answer("redis:7", &tree), "external");
    assert_eq!(answer("quay.io/other/thing", &tree), "external");
}

#[test]
fn what_git_does_not_say_is_reported() {
    let tree =
        with(&[("Makefile", "image:\n\tdocker build -t shop/api -f missing/Dockerfile .\n")]);
    let answer = |image: &str| self::answer(image, &tree);
    assert_eq!(answer("shop/api"), "? Makefile:2 builds it from a file that is not in git");
    assert_eq!(answer("shop/other"), "? published under shop, but nothing here builds it");
    assert!(answer("\"{{ .Values.image }}\"").contains("its name is not in git"));
}

#[test]
fn names_alone_are_only_a_guess() {
    let api = "FROM scratch\nCOPY api /api\nENTRYPOINT [\"/api\"]\n";
    let tree = with(&[("cmd/api/Dockerfile", api)]);
    assert_eq!(answer("shop/api", &tree), "inferred cmd/api");
    // Docker Hub's own image that happens to have the name of something here.
    assert_eq!(answer("api", &tree), "external");
    // A database for the shop is not the shop.
    let tree = with(&[("Dockerfile", "FROM golang\nCOPY . .\nRUN go build ./cmd/api\n")]);
    assert!(answer("shop/clickhouse-shop", &tree).starts_with('?'));
}

#[test]
fn helm_values_fill_in_the_image() {
    let w = look(&with(&[
        ("chart/Chart.yaml", "name: shop\nversion: 1.0.0\nappVersion: '3.1'\n"),
        ("chart/values.yaml", "api:\n  image: {repository: shop/api, tag: ''}\n"),
        (
            "chart/templates/api.yaml",
            "{{- if .Values.api }}\napiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: {{ .Release.Name }}-api\nspec:\n  template:\n    spec:\n      containers:\n      - name: api\n        image: \"{{ .Values.api.image.repository }}:{{ .Values.api.image.tag | default .Chart.AppVersion }}\"\n{{- end }}\n",
        ),
        ("Makefile", "image:\n\tdocker build -t shop/api -f Dockerfile .\n"),
        ("Dockerfile", "FROM golang\nCOPY . .\nRUN go build ./cmd/api\n"),
    ]));
    let l = only(&w);
    assert_eq!((l.image.as_str(), brief(l).as_str()), ("shop/api:3.1", "declared cmd/api"));
}

#[test]
fn terraform_modules_and_a_common_prefix() {
    let w = look(&with(&[
        ("cmd/api/Dockerfile", "FROM golang\nCOPY . .\nRUN go build ./cmd/api\n"),
        ("cmd/worker/Dockerfile", "FROM golang\nCOPY . .\nRUN go build ./cmd/worker\n"),
        (
            "tf/service/main.tf",
            "variable \"name\" {}\nvariable \"tag\" {}\nresource \"aws_ecs_task_definition\" \"this\" {\n  family = var.name\n  container_definitions = jsonencode([{ name = \"main\", image = \"shop/acme-store-${var.name}:${var.tag}\" }])\n}\n",
        ),
        (
            "tf/live/main.tf",
            "module \"api\" {\n  source = \"../service\"\n  name = \"api\"\n}\nmodule \"worker\" {\n  source = \"../service\"\n  name = \"worker\"\n}\nmodule \"other\" {\n  source = \"../service\"\n  name = \"else\"\n}\n",
        ),
    ]));
    let found: Vec<String> =
        w.links.iter().map(|l| format!("{} {}", l.workload, brief(l))).collect();
    assert_eq!(
        found,
        [
            "api inferred cmd/api",
            "else ? published under shop, but nothing here builds it",
            "worker inferred cmd/worker"
        ]
    );
}

#[test]
fn compose_builds_and_inherits() {
    let w = look(&[
        ("api/main.py", PY),
        ("api/Dockerfile", "FROM python\nCOPY . .\nCMD [\"python\", \"main.py\"]\n"),
        ("base/web/main.py", PY),
        ("base/web/Dockerfile", "FROM python\nCOPY . .\n"),
        ("base/compose.yaml", "services:\n  web:\n    build: ./web\n"),
        (
            "compose.yaml",
            "services:\n  api:\n    build: ./api\n  web:\n    extends: {file: base/compose.yaml, service: web}\n  db:\n    image: postgres:17\n",
        ),
    ]);
    let found: Vec<String> = w
        .links
        .iter()
        .filter(|l| l.defined.iter().any(|d| d.starts_with("compose.yaml")))
        .map(|l| format!("{} {}", l.workload, brief(l)))
        .collect();
    assert_eq!(found, ["api declared api", "db external", "web declared base/web"]);
}

#[test]
fn what_a_compose_file_builds_for_itself_is_not_what_is_published() {
    let dev = "FROM alpine\nCOPY api /api\n";
    let tree = with(&[
        ("cmd/api/Dockerfile", "FROM scratch\nCOPY api /api\nENTRYPOINT [\"/api\"]\n"),
        ("dev/a/Dockerfile", dev),
        ("dev/a/compose.yaml", "services:\n  one:\n    image: api\n    build: .\n"),
        ("dev/b/Dockerfile", dev),
        ("dev/b/compose.yaml", "services:\n  two:\n    image: api\n    build: .\n"),
        (
            "k8s/d.yaml",
            "apiVersion: v1\nkind: Pod\nmetadata: {name: p}\nspec:\n  containers:\n  - {name: c, image: 'shop/api:1'}\n",
        ),
    ]);
    let w = look(&tree);
    let pod = w.links.iter().find(|l| l.kind == "Pod").unwrap();
    assert_eq!(pod.dockerfile.as_deref(), Some("shop:cmd/api/Dockerfile"));
    // Each file means its own, so there is nothing ambiguous.
    assert!(w.links.iter().all(|l| brief(l) == "inferred cmd/api"), "{:#?}", w.links);
}

#[test]
fn only_the_stage_that_is_built_counts() {
    let docker = "FROM golang AS api\nCOPY . .\nRUN go build ./cmd/api\nFROM golang AS worker\nCOPY . .\nRUN go build ./cmd/worker\n";
    let tree = with(&[
        ("Dockerfile", docker),
        (
            "Makefile",
            "a:\n\tdocker build --target api -t shop/api .\nb:\n\tdocker build -t shop/worker .\n",
        ),
    ]);
    assert_eq!(answer("shop/api", &tree), "declared cmd/api");
    assert_eq!(answer("shop/worker", &tree), "declared cmd/worker");
}

#[test]
fn builders_without_a_dockerfile() {
    let tree = with(&[(
        "deploy/skaffold.yaml",
        "apiVersion: skaffold/v4beta1\nbuild:\n  artifacts:\n  - image: worker\n    context: ..\n    jib: {project: cmd/worker}\n",
    )]);
    assert_eq!(answer("gcr.io/shop-prod/worker:1", &tree), "declared cmd/worker");
    // A plain name is no claim to everybody else's worker.
    assert_eq!(answer("gcr.io/x/worker:1", &tree), "external");
    assert_eq!(answer("ko://example.com/shop/cmd/api", &tree), "declared cmd/api");
    assert!(answer("ko://example.com/other", &tree).starts_with("? ko builds"));
}

#[test]
fn an_image_that_only_configures_another() {
    let tree = with(&[
        ("proxy/Dockerfile", "FROM nginx:1.27\nCOPY nginx.conf /etc/nginx/\n"),
        ("proxy/nginx.conf", "events {}\n"),
        ("Makefile", "p:\n\tdocker build -t shop/proxy proxy\n"),
    ]);
    assert_eq!(answer("shop/proxy", &tree), "wraps nginx:1.27");
}

#[test]
fn a_helper_is_not_the_program() {
    let docker = "FROM golang AS h\nCOPY . .\nRUN go build -o /migrate ./cmd/worker\n\
                  FROM python\nCOPY . .\nCOPY --from=h /migrate /bin/\nCMD [\"./start.sh\"]\n";
    let tree = with(&[
        ("web/main.py", PY),
        ("web/Dockerfile", docker),
        ("Makefile", "w:\n\tdocker build -t shop/web -f web/Dockerfile .\n"),
    ]);
    assert_eq!(answer("shop/web", &tree), "inferred web");
}

#[test]
fn part_of_a_dockerfile_does_not_speak_for_the_whole() {
    let docker = "FROM golang AS checks\nCOPY . .\nRUN go build ./cmd/worker\n\
                  FROM golang\nCOPY . .\nRUN go build ./cmd/api\n";
    let ci = "jobs:\n  t:\n    steps:\n    - run: docker build --target checks -t shop/app .\n";
    let tree = with(&[("Dockerfile", docker), (".github/workflows/t.yml", ci)]);
    let answer = answer("shop/app:1", &tree);
    assert!(answer.starts_with("? only stage checks of Dockerfile"), "{answer}");
}
