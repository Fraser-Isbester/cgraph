//! What runs: Kubernetes objects with containers, and Compose services.

use super::shell::{Dialect, Vars, expand};
use super::yaml::Node;
use super::{is_known, show};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workload {
    /// `Deployment`, `CronJob`, or `Service (compose)`.
    pub kind: String,
    pub name: String,
    pub containers: Vec<Container>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Container {
    pub name: String,
    /// As written, with holes where git does not say.
    pub image: String,
    pub line: usize,
    /// Runs before the others and ends.
    pub init: bool,
}

/// Any object that lists containers is a workload, whatever its kind: operators define their
/// own.
pub fn kubernetes(doc: &Node) -> Vec<Workload> {
    if doc.get("apiVersion").is_none() {
        return Vec::new();
    }
    let kind = doc.text_at("kind").unwrap_or_default();
    // A definition describes containers without having any.
    if kind == "CustomResourceDefinition" {
        return Vec::new();
    }
    if kind.ends_with("List") {
        return doc.get("items").map_or(&[][..], Node::items).iter().flat_map(kubernetes).collect();
    }
    let mut containers = Vec::new();
    find(doc, &mut containers);
    if containers.is_empty() {
        return Vec::new();
    }
    let name = doc.text_at("metadata.name").or(doc.text_at("metadata.generateName"));
    vec![Workload { kind: kind.to_string(), name: show(name.unwrap_or("?")), containers }]
}

fn find(node: &Node, out: &mut Vec<Container>) {
    for (key, value) in node.entries() {
        let init = key == "initContainers";
        if init || key == "containers" {
            for c in value.items() {
                let Some(image) =
                    c.get("image").filter(|i| i.text().is_some_and(|t| !t.is_empty()))
                else {
                    continue;
                };
                out.push(Container {
                    name: show(c.text_at("name").unwrap_or("?")),
                    image: image.text().unwrap_or_default().to_string(),
                    line: image.line(),
                    init,
                });
            }
        } else {
            find(value, out);
        }
    }
    for item in node.items() {
        find(item, out);
    }
}

/// Compose services that name an image. What is built in place is a build as well, see
/// [`super::build::compose`].
pub fn compose(doc: &Node, vars: &Vars) -> Vec<Workload> {
    let services = doc.get("services").map_or(&[][..], Node::entries);
    services
        .iter()
        .filter_map(|(name, s)| {
            let image = match s.text_at("image") {
                Some(i) => expand(i, vars, Dialect::Shell),
                // Compose names what it builds after the service.
                None if s.get("build").is_some() => name.clone(),
                None => return None,
            };
            let line = s.get("image").or(s.get("build")).map_or(s.line(), Node::line);
            let container = Container { name: name.clone(), image, line, init: false };
            Some(Workload {
                kind: "Service (compose)".into(),
                name: name.clone(),
                containers: vec![container],
            })
        })
        .collect()
}

/// A Compose file with what its services take from others through `extends`. `load` gets a
/// path as written.
pub fn extended(doc: &Node, load: &dyn Fn(&str) -> Option<Node>) -> Node {
    let Node::Map(entries, line) = doc else { return doc.clone() };
    let resolve = |(name, service): &(String, Node)| {
        (name.clone(), extend(service, doc, load, 0).unwrap_or_else(|| service.clone()))
    };
    let entries = entries.iter().map(|(key, value)| match value {
        Node::Map(services, at) if key == "services" => {
            (key.clone(), Node::Map(services.iter().map(resolve).collect(), *at))
        }
        _ => (key.clone(), value.clone()),
    });
    Node::Map(entries.collect(), *line)
}

fn extend(
    service: &Node,
    doc: &Node,
    load: &dyn Fn(&str) -> Option<Node>,
    depth: usize,
) -> Option<Node> {
    let from = service.get("extends").filter(|_| depth < 5)?;
    let name = from.text().or(from.text_at("service"))?;
    let file = from.text_at("file");
    let other = file.map(load);
    let doc = match &other {
        Some(other) => other.as_ref()?,
        None => doc,
    };
    let base = doc.get("services")?.get(name)?;
    let base = extend(base, doc, load, depth + 1).unwrap_or_else(|| base.clone());
    let dir = file.and_then(|f| f.rsplit_once('/')).map_or("", |(dir, _)| dir);
    Some(overlay(service, &base, dir))
}

/// `over` wins, and maps are merged. A build context in `under` is relative to `dir`.
fn overlay(over: &Node, under: &Node, dir: &str) -> Node {
    let (Node::Map(own, line), Node::Map(inherited, _)) = (over, under) else {
        return over.clone();
    };
    let mut out: Vec<(String, Node)> = own
        .iter()
        .map(|(k, v)| (k.clone(), under.get(k).map_or(v.clone(), |u| overlay(v, u, dir))))
        .collect();
    for (key, value) in inherited.iter().filter(|(k, _)| over.get(k).is_none()) {
        let value = match value {
            Node::Scalar(path, at) if !dir.is_empty() && (key == "context" || key == "build") => {
                Node::Scalar(format!("{dir}/{path}"), *at)
            }
            _ => value.clone(),
        };
        out.push((key.clone(), value));
    }
    Node::Map(out, *line)
}

/// `(name, new name)` for each image that a kustomization replaces.
pub fn renames(kustomization: &Node) -> Vec<(String, String)> {
    let images = kustomization.get("images").map_or(&[][..], Node::items);
    images
        .iter()
        .filter_map(|i| Some((i.text_at("name")?, i.text_at("newName")?)))
        .filter(|(a, b)| a != b && is_known(b))
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::yaml::single;
    use super::*;

    #[test]
    fn containers_are_found_anywhere() {
        let doc = single(
            "apiVersion: batch/v1\nkind: CronJob\nmetadata: {name: report}\nspec:\n  jobTemplate:\n    spec:\n      template:\n        spec:\n          initContainers:\n          - {name: wait, image: busybox}\n          containers:\n          - name: main\n            image: shop/report\n          - name: patched\n",
        )
        .unwrap();
        let w = &kubernetes(&doc)[0];
        let got: Vec<_> = w.containers.iter().map(|c| (c.image.as_str(), c.line, c.init)).collect();
        assert_eq!(got, [("busybox", 10, true), ("shop/report", 13, false)]);
        let crd =
            "apiVersion: v1\nkind: CustomResourceDefinition\nspec:\n  containers:\n  - image: x\n";
        assert!(kubernetes(&single(crd).unwrap()).is_empty());
    }
}
