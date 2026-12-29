mod args;
mod mcp;
mod render;

use anyhow::{Context, Result, bail};
use args::{Cli, Command, GraphFormat};
use cgraph_core::graph::Direction;
use cgraph_engine::atlas::Atlas;
use cgraph_engine::index::{self, Options, Report};
use cgraph_engine::model::Model;
use cgraph_engine::survey::Source;
use cgraph_engine::survey::{self, Ground};
use cgraph_engine::{git, verify, wiring};
use cgraph_store::Store;
use clap::Parser;
use render::Out;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        // `cgraph hot | head` closes the pipe early. That is not an error.
        Err(e) if is_broken_pipe(&e) => ExitCode::SUCCESS,
        Err(e) => {
            // It may quote names from a repository.
            eprintln!("cgraph: {}", render::safe_lines(&format!("{e:#}")));
            ExitCode::from(2)
        }
    }
}

fn is_broken_pipe(e: &anyhow::Error) -> bool {
    e.chain()
        .filter_map(|c| c.downcast_ref::<std::io::Error>())
        .any(|e| e.kind() == std::io::ErrorKind::BrokenPipe)
}

/// Where the index lives, and whether cgraph chose that place itself.
pub struct Target {
    pub store: String,
    /// The repository we are in, when the store is that repository's own.
    pub home: Option<PathBuf>,
}

impl Target {
    fn resolve(explicit: Option<&str>, from: &Path) -> Result<Target> {
        if let Some(db) = explicit {
            return Ok(Target { store: db.to_string(), home: None });
        }
        let repo = git::open(from)
            .with_context(|| "run cgraph inside a git repository, or name an index with --db")?;
        let store = git::default_store(&repo);
        let store = store.to_str().context("the repository path is not valid UTF-8")?.to_string();
        Ok(Target { store, home: Some(repo.path().to_path_buf()) })
    }

    /// A model of the present. Indexes first when there is something new, so that nobody
    /// has to remember to.
    pub fn model(&self, frozen: bool) -> Result<Model> {
        if !frozen {
            self.refresh()?;
        }
        Model::load(cgraph_store::open_read_only(&self.store)?.as_mut())
    }

    /// Whether our store is the one kept by the repository at `location`.
    fn belongs_to(&self, location: &str) -> bool {
        let same = |a: &Path, b: &Path| a.canonicalize().ok() == b.canonicalize().ok();
        git::open(Path::new(location))
            .is_ok_and(|r| same(&git::default_store(&r), Path::new(&self.store)))
    }

    /// The repositories themselves, for what is read from them and not from an index.
    pub fn sources(&self) -> Result<Vec<Source>> {
        if let Some(home) = &self.home {
            return Ok(vec![Source { path: home.clone(), ..Source::default() }]);
        }
        let repos = cgraph_store::open_read_only(&self.store)?.repos()?;
        Ok(repos.iter().map(Source::of).collect())
    }

    /// Whether nothing has been indexed here yet.
    pub fn is_empty(&self) -> bool {
        !Path::new(&self.store).exists()
            || cgraph_store::open_read_only(&self.store)
                .and_then(|mut s| s.repos())
                .is_ok_and(|r| r.is_empty())
    }

    pub fn refresh(&self) -> Result<()> {
        if let Some(home) = &self.home
            && !Path::new(&self.store).exists()
        {
            let mut store = cgraph_store::open(&self.store)?;
            index::index(store.as_mut(), home, &Options::default(), &progress)?;
            return Ok(());
        }
        let mut reader = cgraph_store::open_read_only(&self.store)?;
        let mut stale = Vec::new();
        let mut repos = reader.repos()?;
        for repo in &mut repos {
            // Moved or copied, git directory and index and all.
            let moved = self.home.as_ref().filter(|_| !self.belongs_to(&repo.location));
            if let Some(home) = moved {
                repo.location = home.to_str().context("the path is not valid UTF-8")?.to_string();
                stale.push(repo.clone());
                continue;
            }
            // An index can outlive its repository, or have been copied from elsewhere.
            let outdated = repo.extractor != cgraph_lang::outline::EXTRACTOR_VERSION;
            if git::open(Path::new(&repo.location)).is_ok() && (outdated || index::is_stale(repo)?)
            {
                stale.push(repo.clone());
            }
        }
        if repos.is_empty() && self.home.is_none() {
            return Ok(());
        }
        if stale.is_empty() && !repos.is_empty() {
            return Ok(());
        }
        let mut store = cgraph_store::open(&self.store)?;
        if repos.is_empty()
            && let Some(home) = &self.home
        {
            index::index(store.as_mut(), home, &Options::default(), &progress)?;
        }
        for repo in stale {
            let options = Options { name: Some(repo.name.clone()), ..Options::default() };
            index::index(store.as_mut(), Path::new(&repo.location), &options, &progress)?;
        }
        Ok(())
    }
}

/// A counter on stderr, when someone is there to see it.
fn progress(done: usize, total: usize) {
    if total < 200 || !std::io::stderr().is_terminal() {
        return;
    }
    eprint!("\r\x1b[Kindexing {done}/{total} commits");
    if done == total {
        eprint!("\r\x1b[K");
    }
    let _ = std::io::stderr().flush();
}

fn ground(paths: &[PathBuf]) -> Result<Ground> {
    survey::read(&survey::sources(paths)?)
}

fn run(cli: Cli) -> Result<bool> {
    // For real, as `git -C` does, so that every relative path on the command line agrees.
    if let Some(dir) = &cli.repo {
        std::env::set_current_dir(dir).with_context(|| format!("entering {}", dir.display()))?;
    }
    let here = PathBuf::from(".");
    let out = Out::new(cli.json);
    if let Command::Index { paths, name, trunk, rebuild, scip, verify } = cli.command {
        let paths = if paths.is_empty() { vec![here] } else { paths };
        if paths.len() > 1 && cli.db.is_none() {
            bail!("several repositories need a shared index: add --db <file>");
        }
        if paths.len() > 1 && name.is_some() {
            bail!("--name applies to one repository at a time");
        }
        if paths.len() > 1 && !scip.is_empty() {
            bail!("--scip applies to one repository at a time");
        }
        let target = Target::resolve(cli.db.as_deref(), &paths[0])?;
        let mut store = cgraph_store::open(&target.store)?;
        let options = Options { name, trunk, rebuild, scip };
        let reports: Vec<Report> = paths
            .iter()
            .map(|p| {
                index::index(store.as_mut(), p, &options, &progress)
                    .with_context(|| format!("indexing {}", p.display()))
            })
            .collect::<Result<_>>()?;
        // One JSON document per run: the checks are the more telling of the two.
        if !(cli.json && verify) {
            out.reports(&reports, &target.store)?;
        }
        return if verify { checks(store.as_mut(), true, &out) } else { Ok(true) };
    }

    if let Command::Systems { paths, all, limit } = cli.command {
        let paths = if paths.is_empty() { vec![here] } else { paths };
        out.survey(&survey::survey(&ground(&paths)?), all, limit)?;
        return Ok(true);
    }

    if let Command::Wiring { paths, all, why, unresolved } = cli.command {
        let paths = if paths.is_empty() { vec![here] } else { paths };
        out.wiring(&wiring::wiring(&ground(&paths)?), all, why, unresolved)?;
        return Ok(true);
    }

    if let Command::Brief { paths } = cli.command {
        let paths = if paths.is_empty() { vec![here] } else { paths };
        out.brief(&Atlas::new(ground(&paths)?).brief())?;
        return Ok(true);
    }
    if let Command::Map { paths, inside, all, why } = cli.command {
        let paths = if paths.is_empty() { vec![here] } else { paths };
        out.map(&Atlas::new(ground(&paths)?).view(inside.as_deref(), all)?, why)?;
        return Ok(true);
    }

    let target = Target::resolve(cli.db.as_deref(), &here)?;
    let model = || target.model(cli.frozen);
    match cli.command {
        Command::Index { .. }
        | Command::Systems { .. }
        | Command::Wiring { .. }
        | Command::Brief { .. }
        | Command::Map { .. } => {
            unreachable!("handled above")
        }
        Command::Hot { view, level, limit, half_life, as_of, filter, all } => {
            let query = cgraph_engine::views::HotQuery {
                lens: view.into(),
                level: level.into(),
                limit,
                half_life,
                as_of,
                filter: filter.unwrap_or_default(),
                everything: all,
            };
            let m = model()?;
            out.hot(&m.hot(&query), &query, m.as_of(as_of))?;
        }
        Command::Status { half_life } => out.overview(&model()?.overview(half_life))?,
        Command::Show { symbol, half_life } => {
            let m = model()?;
            out.detail(&m.detail(m.find(&symbol)?, half_life, 15))?;
        }
        Command::Graph { symbol, depth, uses, limit, format } => {
            let m = model()?;
            let direction = if uses { Direction::Dependencies } else { Direction::Dependents };
            let hood = m.neighborhood(m.find(&symbol)?, direction, depth, limit);
            match format {
                GraphFormat::Tree => out.neighborhood(&hood)?,
                GraphFormat::Dot => out.dot(&hood)?,
                GraphFormat::Mermaid => out.mermaid(&hood)?,
            }
        }
        Command::Contention { limit } => out.contention(&model()?.contention(), limit)?,
        Command::Flow => out.flow(&model()?)?,
        Command::Reverts { limit } => out.reverts(&model()?.reverts(limit))?,
        Command::Coupling { limit, hidden } => out.coupling(&model()?.coupling(limit, hidden))?,
        Command::Verify { quick } => {
            let mut store = cgraph_store::open_read_only(&target.store)?;
            return checks(store.as_mut(), !quick, &out);
        }
        Command::Mcp => mcp::run(&target, cli.frozen)?,
        #[cfg(feature = "serve")]
        Command::Serve { host, port, allow_host, no_watch } => {
            // Nobody should have to wait minutes for a page that can already show something.
            let first = target.home.clone().filter(|_| !cli.frozen && target.is_empty());
            if first.is_some() {
                cgraph_store::open(&target.store)?;
            } else if !cli.frozen {
                target.refresh()?;
            }
            if !host.is_loopback() {
                eprintln!(
                    "warning: {host} is reachable by other machines and cgraph has no login. \
                     Anyone who can connect can read this code's structure and history."
                );
            }
            let config = cgraph_server::Config {
                store: target.store.clone(),
                addr: std::net::SocketAddr::new(host, port),
                allowed_hosts: allow_host,
                watch: !no_watch && !cli.frozen,
                poll: std::time::Duration::from_secs(2),
                first,
            };
            cgraph_server::serve(config, |addr| println!("cgraph is at http://{addr}"))?;
        }
        #[cfg(feature = "serve")]
        Command::Export { dir } => {
            cgraph_server::export(&model()?, &dir)?;
            eprintln!("wrote {}", dir.display());
        }
    }
    Ok(true)
}

fn checks(store: &mut dyn Store, differential: bool, out: &Out) -> Result<bool> {
    let checks = verify::verify(store, differential, &progress)?;
    out.checks(&checks)?;
    Ok(checks.iter().all(verify::Check::passed))
}
