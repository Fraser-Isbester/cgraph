use crate::*;
use anyhow::Context;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, params};
use std::path::PathBuf;
use std::time::Duration;

pub struct Sqlite {
    conn: Connection,
    path: Option<PathBuf>,
}

struct FileLock {
    _file: std::fs::File,
}
impl Guard for FileLock {}

struct NoLock;
impl Guard for NoLock {}

impl Sqlite {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        // WAL with NORMAL can lose the last transactions on power failure but never
        // corrupts, and anything lost is re-read from git.
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        Self::prepare(conn, Some(path.to_path_buf()))
    }

    /// A private store that vanishes on drop.
    pub fn in_memory() -> Result<Self> {
        Self::prepare(Connection::open_in_memory()?, None)
    }

    fn prepare(conn: Connection, path: Option<PathBuf>) -> Result<Self> {
        conn.busy_timeout(Duration::from_secs(30))?;
        conn.pragma_update(None, "foreign_keys", true)?;
        let schema = include_str!("schema.sql")
            .replace("{id}", "INTEGER PRIMARY KEY")
            .replace("{blob}", "BLOB");

        conn.execute_batch(&schema)?;
        conn.execute(
            "INSERT INTO meta VALUES ('schema', ?1), ('generation', 0) ON CONFLICT DO NOTHING",
            [SCHEMA_VERSION],
        )?;
        let store = Sqlite { conn, path };
        store.check_schema()?;
        Ok(store)
    }

    pub fn open_read_only(path: &Path) -> Result<Self> {
        if !path.exists() {
            bail!("no index at {} (run `cgraph index` first)", path.display());
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(path, flags)
            .with_context(|| format!("opening {}", path.display()))?;
        conn.busy_timeout(Duration::from_secs(30))?;
        let store = Sqlite { conn, path: Some(path.to_path_buf()) };
        store.check_schema()?;
        Ok(store)
    }

    fn check_schema(&self) -> Result<()> {
        let found: i64 = self
            .conn
            .query_row("SELECT value FROM meta WHERE key = 'schema'", [], |r| r.get(0))
            .context("this file is not a cgraph index")?;
        if found != SCHEMA_VERSION {
            bail!(
                "the index was written by an incompatible cgraph (schema {found}, need \
                 {SCHEMA_VERSION}). Delete it and run `cgraph index` again: everything in it \
                 comes from git"
            );
        }
        Ok(())
    }

    fn repo_id(&self, name: &str) -> Result<Option<i64>> {
        Ok(self
            .conn
            .query_row("SELECT id FROM repo WHERE name = ?1", [name], |r| r.get(0))
            .optional()?)
    }
}

fn ensure_repo(tx: &Transaction, name: &str) -> Result<i64> {
    tx.execute("INSERT INTO repo (name) VALUES (?1) ON CONFLICT DO NOTHING", [name])?;
    Ok(tx.query_row("SELECT id FROM repo WHERE name = ?1", [name], |r| r.get(0))?)
}

fn symbol_id(tx: &Transaction, repo: i64, path: &str, qual: &str) -> Result<i64> {
    let found = tx
        .prepare_cached("SELECT id FROM symbol WHERE repo = ?1 AND path = ?2 AND qual = ?3")?
        .query_row(params![repo, path, qual], |r| r.get(0))
        .optional()?;
    if let Some(id) = found {
        return Ok(id);
    }
    tx.prepare_cached("INSERT INTO symbol (repo, path, qual) VALUES (?1, ?2, ?3)")?
        .execute(params![repo, path, qual])?;
    Ok(tx.last_insert_rowid())
}

fn insert_commits(tx: &Transaction, repo: i64, commits: &[Commit], staged: bool) -> Result<()> {
    for c in commits {
        tx.prepare_cached("DELETE FROM commits WHERE repo = ?1 AND oid = ?2")?
            .execute(params![repo, c.oid.0])?;
        tx.prepare_cached(
            "INSERT INTO commits (repo, oid, parents, author, email, author_time, commit_time, \
             subject, patch, boundary, staged) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        )?
        .execute(params![
            repo,
            c.oid.0,
            pack(&c.parents),
            c.author,
            c.email,
            c.author_time,
            c.commit_time,
            c.subject,
            c.patch.map(digest_bytes),
            c.boundary,
            staged
        ])?;
        let commit = tx.last_insert_rowid();
        for ch in &c.changes {
            let symbol = symbol_id(tx, repo, &ch.path, &ch.qual)?;
            let from = ch.from.as_ref().map(|(p, q)| symbol_id(tx, repo, p, q)).transpose()?;
            tx.prepare_cached("INSERT INTO change VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?.execute(
                params![
                    commit,
                    symbol,
                    ch.kind.name(),
                    from,
                    ch.old.map(digest_bytes),
                    ch.new.map(digest_bytes)
                ],
            )?;
        }
    }
    Ok(())
}

fn oid(bytes: Vec<u8>) -> Result<Oid> {
    Oid::from_slice(&bytes)
}

fn digest(bytes: Option<Vec<u8>>) -> Result<Option<u128>> {
    bytes.map(|b| digest_from(&b)).transpose()
}

impl Store for Sqlite {
    fn generation(&mut self) -> Result<i64> {
        let sql = "SELECT value FROM meta WHERE key = 'generation'";
        Ok(self.conn.query_row(sql, [], |r| r.get(0))?)
    }

    fn lock(&self) -> Result<Box<dyn Guard>> {
        let Some(path) = &self.path else { return Ok(Box::new(NoLock)) };
        let mut name = path.as_os_str().to_owned();
        name.push(".lock");
        let file = std::fs::File::create(&name)
            .with_context(|| format!("creating {}", Path::new(&name).display()))?;
        file.lock()?;
        Ok(Box::new(FileLock { _file: file }))
    }

    fn repos(&mut self) -> Result<Vec<Repo>> {
        let names: Vec<String> = self
            .conn
            .prepare("SELECT name FROM repo WHERE published ORDER BY name")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        names.iter().map(|n| self.repo(n)).collect()
    }

    fn commit_ids(&mut self, repo: &str) -> Result<HashMap<Oid, bool>> {
        let Some(id) = self.repo_id(repo)? else { return Ok(HashMap::new()) };
        let mut q = self.conn.prepare("SELECT oid, boundary FROM commits WHERE repo = ?1")?;
        let rows = q.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.map(|r| r.map_err(Into::into).and_then(|(o, b)| Ok((oid(o)?, b)))).collect()
    }

    fn file_ids(&mut self, repo: &str) -> Result<BTreeMap<String, Oid>> {
        let Some(id) = self.repo_id(repo)? else { return Ok(BTreeMap::new()) };
        let mut q = self.conn.prepare("SELECT path, blob FROM file WHERE repo = ?1")?;
        let rows = q.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.map(|r| r.map_err(Into::into).and_then(|(p, b)| Ok((p, oid(b)?)))).collect()
    }

    fn append(&mut self, repo: &str, commits: &[Commit]) -> Result<()> {
        let tx = self.conn.transaction()?;
        let id = ensure_repo(&tx, repo)?;
        insert_commits(&tx, id, commits, true)?;
        tx.commit()?;
        Ok(())
    }

    fn publish(&mut self, p: &Publication) -> Result<()> {
        let tx = self.conn.transaction()?;
        if let Some(staged_as) = &p.staged_as {
            ensure_repo(&tx, staged_as)?;
            tx.execute("DELETE FROM repo WHERE name = ?1", [&p.repo.name])?;
            tx.execute("UPDATE repo SET name = ?2 WHERE name = ?1", [staged_as, &p.repo.name])?;
        }
        let id = ensure_repo(&tx, &p.repo.name)?;
        tx.execute(
            "UPDATE repo SET location = ?2, extractor = ?3, trunk_name = ?4, trunk = ?5, \
             trunk_pinned = ?6, boundary = ?7, published = TRUE WHERE id = ?1",
            params![
                id,
                p.repo.location,
                p.repo.extractor,
                p.repo.trunk_name,
                p.repo.trunk.map(|o| o.0),
                p.repo.trunk_pinned,
                pack(&p.repo.boundary)
            ],
        )?;
        tx.execute("DELETE FROM head WHERE repo = ?1", [id])?;
        for h in &p.repo.heads {
            tx.prepare_cached("INSERT INTO head VALUES (?1, ?2, ?3, ?4)")?.execute(params![
                id,
                h.name,
                h.oid.0,
                h.squash_patch.map(digest_bytes)
            ])?;
        }
        for path in &p.removed_files {
            tx.prepare_cached("DELETE FROM file WHERE repo = ?1 AND path = ?2")?
                .execute(params![id, path])?;
        }
        for f in &p.changed_files {
            let outline = f.outline.as_ref().map(serde_json::to_string).transpose()?;
            let manifest = f.manifest.as_ref().map(serde_json::to_string).transpose()?;
            tx.prepare_cached("INSERT OR REPLACE INTO file VALUES (?1, ?2, ?3, ?4, ?5)")?
                .execute(params![id, f.path, f.blob.0, outline, manifest])?;
        }
        for o in &p.pruned {
            tx.prepare_cached("DELETE FROM commits WHERE repo = ?1 AND oid = ?2")?
                .execute(params![id, o.0])?;
        }
        insert_commits(&tx, id, &p.replaced, false)?;
        tx.execute("UPDATE commits SET staged = FALSE WHERE repo = ?1 AND staged", [id])?;
        tx.execute("UPDATE meta SET value = value + 1 WHERE key = 'generation'", [])?;
        tx.commit()?;
        Ok(())
    }

    fn load(&mut self, name: &str) -> Result<Option<Snapshot>> {
        // One transaction, so a concurrent publish cannot tear the snapshot.
        let tx = self.conn.transaction()?;
        let found: Option<(i64, bool)> = tx
            .query_row("SELECT id, published FROM repo WHERE name = ?1", [name], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        let Some((id, true)) = found else { return Ok(None) };
        let repo = read_repo(&tx, id)?;

        let mut commits = Vec::new();
        let mut index = HashMap::new();
        {
            let mut q = tx.prepare(
                "SELECT id, oid, parents, author, email, author_time, commit_time, subject, \
                 patch, boundary FROM commits WHERE repo = ?1 AND NOT staged ORDER BY oid",
            )?;
            let mut rows = q.query([id])?;
            while let Some(r) = rows.next()? {
                index.insert(r.get::<_, i64>(0)?, commits.len());
                commits.push(Commit {
                    oid: oid(r.get(1)?)?,
                    parents: unpack(&r.get::<_, Vec<u8>>(2)?)?,
                    author: r.get(3)?,
                    email: r.get(4)?,
                    author_time: r.get(5)?,
                    commit_time: r.get(6)?,
                    subject: r.get(7)?,
                    patch: digest(r.get(8)?)?,
                    boundary: r.get(9)?,
                    changes: Vec::new(),
                });
            }
        }
        let mut symbols: HashMap<i64, (String, String)> = HashMap::new();
        {
            let mut q = tx.prepare("SELECT id, path, qual FROM symbol WHERE repo = ?1")?;
            let mut rows = q.query([id])?;
            while let Some(r) = rows.next()? {
                symbols.insert(r.get(0)?, (r.get(1)?, r.get(2)?));
            }
        }
        {
            let mut q = tx.prepare(
                "SELECT ch.commit_id, ch.symbol, ch.kind, ch.from_symbol, ch.old, ch.new \
                 FROM commits c JOIN change ch ON ch.commit_id = c.id WHERE c.repo = ?1 AND NOT c.staged",
            )?;
            let mut rows = q.query([id])?;
            while let Some(r) = rows.next()? {
                let (path, qual) = symbols[&r.get::<_, i64>(1)?].clone();
                let kind: String = r.get(2)?;
                let from: Option<i64> = r.get(3)?;
                commits[index[&r.get::<_, i64>(0)?]].changes.push(Change {
                    path,
                    qual,
                    kind: kind_from(&kind)?,
                    from: from.map(|f| symbols[&f].clone()),
                    old: digest(r.get(4)?)?,
                    new: digest(r.get(5)?)?,
                });
            }
        }
        for c in &mut commits {
            c.changes.sort_unstable();
        }
        let mut files = Vec::new();
        {
            let mut q = tx.prepare(
                "SELECT path, blob, outline, manifest FROM file WHERE repo = ?1 ORDER BY path",
            )?;
            let mut rows = q.query([id])?;
            while let Some(r) = rows.next()? {
                let parse = |col| -> Result<Option<String>> { Ok(r.get(col)?) };
                files.push(File {
                    path: r.get(0)?,
                    blob: oid(r.get(1)?)?,
                    outline: parse(2)?.map(|t| serde_json::from_str(&t)).transpose()?,
                    manifest: parse(3)?.map(|t| serde_json::from_str(&t)).transpose()?,
                });
            }
        }
        Ok(Some(Snapshot { repo, commits, files }))
    }

    fn remove(&mut self, repo: &str) -> Result<()> {
        let tx = self.conn.transaction()?;
        if tx.execute("DELETE FROM repo WHERE name = ?1", [repo])? > 0 {
            tx.execute("UPDATE meta SET value = value + 1 WHERE key = 'generation'", [])?;
        }
        tx.commit()?;
        Ok(())
    }
}

impl Sqlite {
    fn repo(&self, name: &str) -> Result<Repo> {
        let id = self.repo_id(name)?.with_context(|| format!("no repository {name:?}"))?;
        read_repo(&self.conn, id)
    }
}

fn read_repo(conn: &Connection, id: i64) -> Result<Repo> {
    let mut heads: Vec<Head> = Vec::new();
    let mut q = conn.prepare("SELECT name, oid, squash_patch FROM head WHERE repo = ?1")?;
    let mut rows = q.query([id])?;
    while let Some(r) = rows.next()? {
        heads.push(Head {
            name: r.get(0)?,
            oid: oid(r.get(1)?)?,
            squash_patch: digest(r.get(2)?)?,
        });
    }
    heads.sort();
    let sql = "SELECT name, location, extractor, trunk_name, trunk, trunk_pinned, boundary \
               FROM repo WHERE id = ?1";
    let mut q = conn.prepare(sql)?;
    let mut rows = q.query([id])?;
    let r = rows.next()?.context("the repository is gone")?;
    Ok(Repo {
        name: r.get(0)?,
        location: r.get(1)?,
        extractor: r.get(2)?,
        trunk_name: r.get(3)?,
        trunk: r.get::<_, Option<Vec<u8>>>(4)?.map(oid).transpose()?,
        trunk_pinned: r.get(5)?,
        boundary: unpack(&r.get::<_, Vec<u8>>(6)?)?,
        heads,
    })
}
