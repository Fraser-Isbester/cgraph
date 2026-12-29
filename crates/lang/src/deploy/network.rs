//! Who a container is told to talk to: addresses in its environment, arguments and
//! configuration, and the names under which other things in the same files can be reached.

use super::yaml::Node;
use super::{HOLE, is_known};

/// Text that configures a container.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Said {
    /// The variable or file it is in. Empty for an argument.
    pub key: String,
    pub text: String,
    pub line: usize,
}

/// Where the rest of a container's configuration is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigRef {
    pub map: String,
    /// One entry of it, and the variable that gets it. Otherwise all of it.
    pub one: Option<(String, String)>,
}

/// A Kubernetes `Service`: a name for the pods with these labels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub name: String,
    pub selector: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigMap {
    pub name: String,
    pub data: Vec<Said>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Address {
    pub scheme: Option<String>,
    /// As written, with holes.
    pub host: String,
}

impl Address {
    /// The name of the service, when this can be the address of one in the same cluster or
    /// Compose project. `redis.example.com` is not `redis`.
    pub fn service(&self) -> Option<&str> {
        let labels: Vec<&str> = self.host.split('.').collect();
        let first = labels[0];
        let inside = match labels[1..] {
            [] => true,
            // `service.namespace`.
            [ns] => !is_domain_end(ns),
            [.., "svc"] | [.., "svc", _] => true,
            _ => self.host.ends_with(".cluster.local"),
        };
        // `…-redis` is a name. `…` is not.
        let letters = first.chars().filter(|c| *c != HOLE && c.is_alphanumeric()).count();
        (inside && letters >= 2).then_some(first)
    }

    /// What kind of store or broker the scheme speaks to.
    pub fn store(&self) -> Option<&'static str> {
        let scheme = self.scheme.as_deref()?;
        // `postgresql+asyncpg://`.
        Some(match scheme.split('+').next()? {
            "postgres" | "postgresql" | "psql" => "PostgreSQL",
            "mysql" | "mysql2" | "mariadb" => "MySQL",
            "mongodb" => "MongoDB",
            "redis" | "rediss" | "valkey" => "Redis",
            "amqp" | "amqps" => "RabbitMQ",
            "nats" => "NATS",
            "kafka" => "Kafka",
            "clickhouse" => "ClickHouse",
            "cassandra" => "Cassandra",
            "elasticsearch" => "Elasticsearch",
            "s3" => "S3",
            "gs" => "Google Cloud Storage",
            "memcached" | "memcache" => "Memcached",
            "sqlserver" | "mssql" => "SQL Server",
            _ => return None,
        })
    }
}

fn is_domain_end(label: &str) -> bool {
    matches!(
        label,
        "com"
            | "org"
            | "net"
            | "io"
            | "dev"
            | "ai"
            | "co"
            | "app"
            | "cloud"
            | "sh"
            | "me"
            | "eu"
            | "us"
            | "uk"
            | "de"
            | "edu"
            | "gov"
            | "info"
            | "xyz"
            | "tech"
            | "internal"
            | "local"
            | "localhost"
            | "test"
            | "example"
            | "invalid"
            | "lan"
            | "run"
            | "so"
            | "tools"
    )
}

/// Addresses in configuration. A lone word counts only where the key asks for a host.
pub fn addresses(said: &Said) -> Vec<Address> {
    let key = said.key.to_ascii_uppercase();
    let asks = ["HOST", "ADDR", "URL", "URI", "SERVER", "SERVICE", "ENDPOINT", "BROKER", "UPSTREAM"]
        .iter()
        .any(|k| key.contains(k))
        // `SERVICE_NAME` is what it calls itself.
        && !key.ends_with("NAME");
    let mut out: Vec<Address> = Vec::new();
    let stops = |c: char| c.is_whitespace() || ",;\"'|()[]{}<>`".contains(c);
    for token in said.text.split(stops).filter(|t| !t.is_empty()) {
        out.extend(address(token, asks));
    }
    out.sort();
    out.dedup();
    out
}

fn address(token: &str, asks: bool) -> Option<Address> {
    let (scheme, rest) = match token.split_once("://") {
        Some((before, rest)) => {
            let scheme = before.rsplit(['=', ':']).next()?.to_ascii_lowercase();
            let authority = rest.split(['/', '?', '#']).next()?;
            (Some(scheme), authority.rsplit('@').next()?)
        }
        // `--redis=redis:6379`, `host=postgres`.
        None => (None, token.rsplit('=').next()?),
    };
    let (host, port) = match rest.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (rest, None),
    };
    let is_port = |p: &str| {
        let p = p.split('/').next().unwrap_or(p);
        p.len() >= 2 && p.len() <= 5 && p.chars().all(|c| c.is_ascii_digit()) || p.contains(HOLE)
    };
    let clear = match (&scheme, port) {
        (Some(_), _) => true,
        (None, Some(port)) => is_port(port),
        (None, None) => {
            let named = token.strip_prefix("host=").is_some();
            asks || named || host.ends_with(".svc") || host.ends_with(".svc.cluster.local")
        }
    };
    let fits = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_') || c == HOLE;
    let is_host = !host.is_empty()
        && host.chars().all(fits)
        && host.starts_with(|c: char| c.is_ascii_alphanumeric() || c == HOLE)
        && !host.chars().all(|c| c.is_ascii_digit() || c == '.')
        && !matches!(host, "localhost" | "true" | "false");
    (clear && is_host).then(|| Address { scheme, host: host.trim_end_matches('.').to_string() })
}

/// `env`, `args` and `command` of a container, and the config maps that fill its environment.
pub fn configured(container: &Node) -> (Vec<Said>, Vec<ConfigRef>) {
    let (mut said, mut refs) = (Vec::new(), Vec::new());
    // ECS says `environment`.
    let env = ["env", "environment"].iter().filter_map(|k| container.get(k));
    for e in env.flat_map(Node::items) {
        let key = e.text_at("name").unwrap_or_default();
        if let Some(text) = e.text_at("value") {
            let line = e.get("value").map_or(e.line(), Node::line);
            said.push(Said { key: key.into(), text: text.into(), line });
        } else if let Some(r) = e.at("valueFrom.configMapKeyRef")
            && let (Some(map), Some(entry)) = (r.text_at("name"), r.text_at("key"))
        {
            refs.push(ConfigRef { map: map.into(), one: Some((entry.into(), key.into())) });
        }
    }
    for e in container.get("envFrom").map_or(&[][..], Node::items) {
        refs.extend(e.text_at("configMapRef.name").map(|m| ConfigRef { map: m.into(), one: None }));
    }
    said.extend(arguments(container));
    (said, refs)
}

fn arguments(container: &Node) -> Vec<Said> {
    let mut out = Vec::new();
    for key in ["command", "args"] {
        let Some(value) = container.get(key) else { continue };
        for part in std::iter::once(value).chain(value.items()) {
            if let Some(text) = part.text() {
                out.push(Said { key: String::new(), text: text.into(), line: part.line() });
            }
        }
    }
    out
}

/// The same for a Compose service, with what it says it depends on.
pub fn compose(service: &Node, expand: &dyn Fn(&str) -> String) -> Vec<Said> {
    let mut out = arguments(service);
    if let Some(env) = service.get("environment") {
        for (key, value) in env.entries() {
            if let Some(text) = value.text() {
                out.push(Said { key: key.clone(), text: text.into(), line: value.line() });
            }
        }
        for item in env.items() {
            if let Some((key, text)) = item.text().and_then(|t| t.split_once('=')) {
                out.push(Said { key: key.into(), text: text.into(), line: item.line() });
            }
        }
    }
    for s in &mut out {
        s.text = expand(&s.text);
    }
    out
}

/// Services that a Compose service names as such.
pub fn depends_on(service: &Node) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    for key in ["depends_on", "links"] {
        let Some(value) = service.get(key) else { continue };
        out.extend(value.entries().iter().map(|(name, v)| (name.clone(), v.line())));
        for item in value.items() {
            // `links` may give the other an alias.
            let name = item.text().and_then(|t| t.split(':').next());
            out.extend(name.map(|n| (n.to_string(), item.line())));
        }
    }
    out
}

pub fn endpoint(doc: &Node) -> Option<Endpoint> {
    if doc.text_at("kind") != Some("Service") || doc.text_at("apiVersion") != Some("v1") {
        return None;
    }
    let selector = doc.at("spec.selector")?;
    let selector = pairs(selector);
    let name = doc.text_at("metadata.name")?.to_string();
    (!selector.is_empty()).then_some(Endpoint { name, selector })
}

pub fn pairs(map: &Node) -> Vec<(String, String)> {
    let pairs = map.entries().iter();
    pairs.filter_map(|(k, v)| Some((k.clone(), v.text()?.to_string()))).collect()
}

/// Labels anywhere in an object: its own and those of the pods it makes.
pub fn labels(node: &Node, out: &mut Vec<(String, String)>) {
    for (key, value) in node.entries() {
        if key == "labels" || key == "matchLabels" {
            out.extend(pairs(value));
        } else {
            labels(value, out);
        }
    }
    for item in node.items() {
        labels(item, out);
    }
}

/// Config maps that a pod mounts as files.
pub fn mounted(node: &Node, out: &mut Vec<ConfigRef>) {
    for (key, value) in node.entries() {
        if key == "volumes" {
            for v in value.items() {
                let name = v.text_at("configMap.name");
                out.extend(name.map(|m| ConfigRef { map: m.into(), one: None }));
            }
        } else {
            mounted(value, out);
        }
    }
}

pub fn config_maps(doc: &Node) -> Vec<ConfigMap> {
    if doc.text_at("kind") == Some("ConfigMap") {
        let Some(name) = doc.text_at("metadata.name") else { return Vec::new() };
        let entries = doc.get("data").map_or(&[][..], Node::entries).iter();
        let data = entries.filter_map(|(k, v)| {
            Some(Said { key: k.clone(), text: v.text()?.to_string(), line: v.line() })
        });
        return vec![ConfigMap { name: name.into(), data: data.collect() }];
    }
    // Kustomize writes them from literals.
    let made = doc.get("configMapGenerator").map_or(&[][..], Node::items);
    made.iter()
        .filter_map(|m| {
            let literals = m.get("literals").map_or(&[][..], Node::items).iter();
            let data = literals.filter_map(|l| {
                let (key, text) = l.text()?.split_once('=')?;
                Some(Said { key: key.into(), text: text.into(), line: l.line() })
            });
            Some(ConfigMap { name: m.text_at("name")?.into(), data: data.collect() })
        })
        .collect()
}

/// Whether a selector picks something with these labels. A hole matches the same hole only,
/// which holds within one chart.
pub fn selects(selector: &[(String, String)], labels: &[(String, String)]) -> bool {
    selector.iter().any(|(_, v)| is_known(v)) && selector.iter().all(|s| labels.contains(s))
}

#[cfg(test)]
mod tests {
    use super::super::yaml::single;
    use super::*;

    fn hosts(key: &str, text: &str) -> Vec<String> {
        let said = Said { key: key.into(), text: text.into(), line: 1 };
        addresses(&said).iter().filter_map(|a| a.service()).map(String::from).collect()
    }

    #[test]
    fn addresses_of_services() {
        assert_eq!(hosts("CART_ADDR", "cart:7070"), ["cart"]);
        assert_eq!(hosts("X", "http://user:pw@cart.shop.svc.cluster.local:80/x"), ["cart"]);
        assert_eq!(hosts("X", "jdbc:postgresql://db/x?host=y"), ["db"]);
        assert_eq!(hosts("DB_HOST", "db"), ["db"]);
        assert_eq!(hosts("", "--redis=redis:6379"), ["redis"]);
        assert_eq!(hosts("BROKERS", "kafka-0:9092,kafka-1:9092"), ["kafka-0", "kafka-1"]);
        assert_eq!(hosts("URL", "http://cart.shop:80"), ["cart"]);
        for (key, text) in [
            ("LOG_LEVEL", "info"),
            ("URL", "https://redis.example.com/x"),
            ("URL", "https://github.com"),
            ("SERVICE_NAME", "cart"),
            ("ADDR", "0.0.0.0:80"),
            ("ADDR", "localhost:80"),
            ("ADDR", ":8080"),
            ("TIME", "10:30"),
            ("RATIO", "a:b"),
        ] {
            assert!(hosts(key, text).is_empty(), "{key}={text}");
        }
        let pg = Said { key: "X".into(), text: format!("postgres://u:p@{HOLE}/x"), line: 1 };
        assert_eq!(addresses(&pg)[0].store(), Some("PostgreSQL"));
        assert_eq!(addresses(&pg)[0].service(), None);
    }

    #[test]
    fn a_service_finds_its_pods() {
        let service = single(
            "apiVersion: v1\nkind: Service\nmetadata: {name: cart}\nspec: {selector: {app: cart}}\n",
        )
        .unwrap();
        let pods =
            single("kind: Deployment\nspec: {template: {metadata: {labels: {app: cart, v: a}}}}\n")
                .unwrap();
        let mut found = Vec::new();
        labels(&pods, &mut found);
        assert!(selects(&endpoint(&service).unwrap().selector, &found));
        assert!(!selects(&[("app".into(), "pay".into())], &found));
        assert!(!selects(&[], &found));
    }
}
