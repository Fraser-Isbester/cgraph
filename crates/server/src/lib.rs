//! A window onto a store.
//!
//! Every route is a `GET`, the store is opened read-only, and nothing a client sends can
//! change either git or the index. When `watch` is on, this *process* re-indexes as refs
//! move, over its own separate handle; HTTP has no way to ask for it.

mod api;
mod assets;
mod export;

pub use export::export;

use anyhow::{Context, Result};
use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use cgraph_engine::atlas::Atlas;
use cgraph_engine::git;
use cgraph_engine::index::{self, Options};
use cgraph_engine::model::Model;
use cgraph_engine::survey::{self, Source};
use cgraph_store::{Repo, Store};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::watch;

#[derive(Clone, Debug)]
pub struct Config {
    /// Store path or URL.
    pub store: String,
    pub addr: SocketAddr,
    /// Extra `Host` names to answer to.
    pub allowed_hosts: Vec<String>,
    /// Follow the indexed repositories as their refs move.
    pub watch: bool,
    pub poll: Duration,
    /// A repository that is not in the store yet. Its systems can be looked at while its history
    /// is indexed, which can take minutes.
    pub first: Option<PathBuf>,
}

/// How far the first index is.
#[derive(Clone, Debug, serde::Serialize)]
pub struct Indexing {
    pub name: String,
    pub done: usize,
    pub total: usize,
    pub error: Option<String>,
}

/// What browsers are told when something new is published.
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct Tick {
    pub generation: i64,
    /// Ids of nodes changed by commits that were not there before.
    pub pulse: Vec<String>,
}

pub struct App {
    /// With the generation it was loaded at.
    model: RwLock<(i64, Arc<Model>)>,
    tick: watch::Sender<Tick>,
    /// Read from the repositories after the model is there, because it can take a while and
    /// most pages do without. With the generation it is of.
    atlas: watch::Sender<Option<(i64, Read)>>,
    first: Option<PathBuf>,
    /// `None` once there is an index.
    indexing: watch::Sender<Option<Indexing>>,
    allowed_hosts: Vec<String>,
}

type Read = Result<Arc<Atlas>, String>;

impl App {
    pub fn new(generation: i64, model: Model, config: &Config) -> Arc<App> {
        let first = config.first.clone().filter(|_| model.repos.is_empty());
        let indexing = first.as_ref().map(|path| Indexing {
            name: git::open(path).map(|r| git::default_name(&r)).unwrap_or_default(),
            done: 0,
            total: 0,
            error: None,
        });
        let app = Arc::new(App {
            model: RwLock::new((generation, Arc::new(model))),
            tick: watch::Sender::new(Tick { generation, pulse: vec![] }),
            atlas: watch::Sender::new(None),
            first,
            indexing: watch::Sender::new(indexing),
            allowed_hosts: config.allowed_hosts.clone(),
        });
        app.survey();
        app
    }

    /// Read the systems of the current model, on a thread of its own.
    fn survey(self: &Arc<Self>) {
        let app = self.clone();
        std::thread::spawn(move || {
            let (generation, model) = app.model();
            let before = app.atlas.borrow().clone().and_then(|(_, read)| read.ok());
            let read = match &app.first {
                Some(path) if model.repos.is_empty() => {
                    let source = Source { path: path.clone(), ..Source::default() };
                    survey::read(&[source]).map(Atlas::new)
                }
                _ => Atlas::of_model(&model, before.as_deref()),
            };
            let read = read.map(Arc::new).map_err(|e| format!("{e:#}"));
            app.atlas.send_if_modified(|now| {
                let newer = now.as_ref().is_none_or(|(g, _)| *g <= generation);
                if newer {
                    *now = Some((generation, read));
                }
                newer
            });
        });
    }

    /// Waits until the systems of the current model have been read.
    async fn atlas(&self) -> (i64, Read) {
        let wanted = self.model().0;
        let mut atlas = self.atlas.subscribe();
        let ready = atlas
            .wait_for(|a| a.as_ref().is_some_and(|(g, _)| *g >= wanted))
            .await
            .map(|a| a.clone());
        ready.ok().flatten().unwrap_or((wanted, Err("the server is stopping".into())))
    }

    fn model(&self) -> (i64, Arc<Model>) {
        self.model.read().expect("no panics while held").clone()
    }

    /// Swap in a newer model and tell every open page.
    pub fn publish(self: &Arc<Self>, generation: i64, model: Model) {
        let pulse = pulse(&self.model().1, &model);
        *self.model.write().expect("no panics while held") = (generation, Arc::new(model));
        self.survey();
        self.tick.send_replace(Tick { generation, pulse });
    }
}

const MAX_PULSE: usize = 500;

fn pulse(old: &Model, new: &Model) -> Vec<String> {
    let known: HashSet<_> =
        old.repos.iter().flat_map(|r| r.commits.iter().map(|c| c.oid)).collect();
    let mut nodes: Vec<u32> = new
        .events
        .iter()
        .filter(|e| !known.contains(&new.repos[e.repo as usize].commits[e.commit as usize].oid))
        .map(|e| e.node)
        .collect();
    nodes.sort_unstable();
    nodes.dedup();
    nodes.truncate(MAX_PULSE);
    nodes.into_iter().map(|n| new.graph.node(n).id()).collect()
}

/// Serve until interrupted. `ready` gets the address actually bound.
pub fn serve(config: Config, ready: impl FnOnce(SocketAddr)) -> Result<()> {
    let mut store = cgraph_store::open_read_only(&config.store)?;
    let generation = store.generation()?;
    let empty = config.first.is_some() && store.repos()?.is_empty();
    let model = if empty { Model::build(Vec::new())? } else { Model::load(store.as_mut())? };
    let app = App::new(generation, model, &config);

    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind(config.addr)
            .await
            .with_context(|| format!("listening on {}", config.addr))?;
        ready(listener.local_addr()?);
        std::thread::spawn({
            let (app, config) = (app.clone(), config.clone());
            move || follow(&app, &config, store, generation)
        });
        let stop = async {
            let _ = tokio::signal::ctrl_c().await;
        };
        // Event streams never finish by themselves, so do not wait for connections to drain.
        tokio::select! {
            served = async { axum::serve(listener, router(app)).await } => served?,
            () = stop => {}
        }
        Ok(())
    })
}

/// Reload whenever the store's generation moves, whoever moved it.
fn follow(app: &Arc<App>, config: &Config, mut store: Box<dyn Store>, mut seen: i64) {
    let mut troubles = HashMap::new();
    let mut started = app.first.clone();
    loop {
        match started.take() {
            Some(path) => index_first(app, config, &path),
            None => std::thread::sleep(config.poll),
        }
        if config.watch
            && let Err(e) = reindex(config, store.as_mut(), &mut troubles)
        {
            eprintln!("watch: {e:#}");
        }
        let mut reload = || -> Result<()> {
            let now = store.generation()?;
            if now != seen {
                app.publish(now, Model::load(store.as_mut())?);
                seen = now;
                app.indexing.send_replace(None);
            }
            Ok(())
        };
        if let Err(e) = reload() {
            eprintln!("reload: {e:#}");
        }
    }
}

fn index_first(app: &App, config: &Config, path: &Path) {
    let told = std::sync::Mutex::new(Instant::now());
    let progress = |done: usize, total: usize| {
        let mut told = told.lock().expect("no panics while held");
        if done == 0 || told.elapsed() > Duration::from_millis(200) {
            *told = Instant::now();
            app.indexing.send_modify(|now| {
                if let Some(now) = now {
                    (now.done, now.total) = (done, total);
                }
            });
        }
    };
    let run = || -> Result<()> {
        let mut writer = cgraph_store::open(&config.store)?;
        index::index(writer.as_mut(), path, &Options::default(), &progress)?;
        Ok(())
    };
    if let Err(e) = run() {
        eprintln!("index: {e:#}");
        app.indexing.send_modify(|now| {
            if let Some(now) = now {
                now.error = Some(format!("{e:#}"));
            }
        });
    }
}

/// Bring every repository up to date. One that is in trouble does not hold up the others,
/// and is mentioned when its trouble changes rather than on every pass.
fn reindex(
    config: &Config,
    reader: &mut dyn Store,
    troubles: &mut HashMap<String, String>,
) -> Result<()> {
    for repo in reader.repos()? {
        let trouble = catch_up(config, &repo).err().map(|e| format!("{e:#}")).unwrap_or_default();
        let before = troubles.insert(repo.name.clone(), trouble.clone());
        if !trouble.is_empty() && before.as_ref() != Some(&trouble) {
            eprintln!("watch: {}: {trouble}", repo.name);
        }
    }
    Ok(())
}

fn catch_up(config: &Config, repo: &Repo) -> Result<()> {
    if index::is_stale(repo)? {
        let options = Options { name: Some(repo.name.clone()), ..Options::default() };
        let mut writer = cgraph_store::open(&config.store)?;
        index::index(writer.as_mut(), Path::new(&repo.location), &options, &|_, _| {})?;
    }
    Ok(())
}

pub fn router(app: Arc<App>) -> axum::Router {
    api::routes()
        .fallback(assets::serve)
        .layer(middleware::from_fn_with_state(app.clone(), guard))
        .with_state(app)
}

/// Applies to every response, assets and errors included.
async fn guard(State(app): State<Arc<App>>, request: Request, next: Next) -> Response {
    let mut response = if !matches!(*request.method(), Method::GET | Method::HEAD) {
        (StatusCode::METHOD_NOT_ALLOWED, "cgraph serves reads only\n").into_response()
    } else if !host_is_allowed(&app, &request) {
        let help = "unrecognised Host header; see `cgraph serve --allow-host`\n";
        (StatusCode::MISDIRECTED_REQUEST, help).into_response()
    } else {
        next.run(request).await
    };
    let headers = response.headers_mut();
    for (name, value) in [
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
             img-src 'self' data:; connect-src 'self'; worker-src 'self'; \
             base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
        ),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::CACHE_CONTROL, "no-cache"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

/// A web page can point its own domain at 127.0.0.1 and then read what is served there. It
/// cannot forge the `Host` header while doing so, so names we do not know are refused. Bare
/// addresses are safe: no domain is involved.
fn host_is_allowed(app: &App, request: &Request) -> bool {
    let Some(host) = request.headers().get(header::HOST).and_then(|h| h.to_str().ok()) else {
        return false;
    };
    let name = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(v6),
        None => host.rsplit_once(':').map_or(host, |(name, _)| name),
    };
    name.eq_ignore_ascii_case("localhost")
        || name.parse::<IpAddr>().is_ok()
        || app.allowed_hosts.iter().any(|h| h.eq_ignore_ascii_case(name))
}
