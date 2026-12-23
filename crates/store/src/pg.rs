//! Postgres, for a store shared between machines. Same tables, same semantics as SQLite.
//!
//! Connections are not encrypted by cgraph. Use a local socket, a private network or a
//! tunnel.

use crate::*;
use anyhow::Context;
use postgres::{Client, GenericClient, NoTls};

/// Arbitrary but fixed: the advisory lock every cgraph indexer takes.
const LOCK: i64 = 0x6367_7261_7068;

pub struct Postgres {
    client: Client,
    url: String,
}

struct AdvisoryLock {
    _client: Client,
}
impl Guard for AdvisoryLock {}

fn connect(url: &str) -> Result<Client> {
    // The URL may hold a password, so it stays out of the error.
    Client::connect(url, NoTls).context("connecting to Postgres")
}

impl Postgres {
    pub fn open(url: &str) -> Result<Self> {
        let mut client = connect(url)?;
        let schema = include_str!("schema.sql")
            .replace("{id}", "BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY")
            .replace("{blob}", "BYTEA");
        // Concurrent CREATE IF NOT EXISTS can still collide in Postgres.
        let mut tx = client.transaction()?;
        tx.execute("SELECT pg_advisory_xact_lock($1)", &[&(LOCK + 1)])?;
        tx.batch_execute(&schema)?;
        tx.execute(
            "INSERT INTO meta VALUES ('schema', $1), ('generation', 0) ON CONFLICT DO NOTHING",
            &[&SCHEMA_VERSION],
        )?;
        tx.commit()?;
        Self::checked(client, url)
    }

    pub fn open_read_only(url: &str) -> Result<Self> {
        let mut client = connect(url)?;
        client.batch_execute("SET default_transaction_read_only = on")?;
        Self::checked(client, url)
    }

    fn checked(mut client: Client, url: &str) -> Result<Self> {
        let row = client
            .query_one("SELECT value FROM meta WHERE key = 'schema'", &[])
            .context("this database holds no cgraph index (run `cgraph index` first)")?;
        let found: i64 = row.get(0);
        if found != SCHEMA_VERSION {
            bail!("the index has schema {found}, this cgraph needs {SCHEMA_VERSION}");
        }
        Ok(Postgres { client, url: url.to_string() })
    }

    fn repo_id(&mut self, name: &str) -> Result<Option<i64>> {
        Ok(self
            .client
            .query_opt("SELECT id FROM repo WHERE name = $1", &[&name])?
            .map(|r| r.get(0)))
    }
}

fn ensure_repo(tx: &mut impl GenericClient, name: &str) -> Result<i64> {
    tx.execute("INSERT INTO repo (name) VALUES ($1) ON CONFLICT DO NOTHING", &[&name])?;
    Ok(tx.query_one("SELECT id FROM repo WHERE name = $1", &[&name])?.get(0))
}

fn insert_commits(
    tx: &mut impl GenericClient,
    repo: i64,
    commits: &[Commit],
    staged: bool,
) -> Result<()> {
    // Row-at-a-time inserts cost a round trip each, so everything goes in as arrays.
    let oids: Vec<&[u8]> = commits.iter().map(|c| &c.oid.0[..]).collect();
    tx.execute("DELETE FROM commits WHERE repo = $1 AND oid = ANY($2)", &[&repo, &oids])?;
    let parents: Vec<Vec<u8>> = commits.iter().map(|c| pack(&c.parents)).collect();
    let authors: Vec<String> = commits.iter().map(|c| c.author.clone()).collect();
    let emails: Vec<String> = commits.iter().map(|c| c.email.clone()).collect();
    let author_times: Vec<i64> = commits.iter().map(|c| c.author_time).collect();
    let commit_times: Vec<i64> = commits.iter().map(|c| c.commit_time).collect();
    let subjects: Vec<String> = commits.iter().map(|c| c.subject.clone()).collect();
    let patches: Vec<Option<Vec<u8>>> =
        commits.iter().map(|c| c.patch.map(|d| digest_bytes(d).to_vec())).collect();
    let boundaries: Vec<bool> = commits.iter().map(|c| c.boundary).collect();
    let rows = tx.query(
        "INSERT INTO commits (repo, oid, parents, author, email, author_time, commit_time, \
         subject, patch, boundary, staged) SELECT $1, u.*, $11 FROM UNNEST($2::bytea[], $3::bytea[], \
         $4::text[], $5::text[], $6::bigint[], $7::bigint[], $8::text[], $9::bytea[], \
         $10::boolean[]) AS u RETURNING oid, id",
        &[
            &repo,
            &oids,
            &parents,
            &authors,
            &emails,
            &author_times,
            &commit_times,
            &subjects,
            &patches,
            &boundaries,
            &staged,
        ],
    )?;
    let ids: HashMap<Oid, i64> =
        rows.iter().map(|r| Ok((Oid::from_slice(r.get(0))?, r.get(1)))).collect::<Result<_>>()?;

    let mut wanted: Vec<(&str, &str)> = Vec::new();
    for ch in commits.iter().flat_map(|c| &c.changes) {
        wanted.push((&ch.path, &ch.qual));
        wanted.extend(ch.from.iter().map(|(p, q)| (p.as_str(), q.as_str())));
    }
    wanted.sort_unstable();
    wanted.dedup();
    let (paths, quals): (Vec<&str>, Vec<&str>) = wanted.into_iter().unzip();
    tx.execute(
        "INSERT INTO symbol (repo, path, qual) SELECT $1, * FROM UNNEST($2::text[], \
         $3::text[]) ON CONFLICT DO NOTHING",
        &[&repo, &paths, &quals],
    )?;
    let symbols: HashMap<(String, String), i64> = tx
        .query(
            "SELECT s.path, s.qual, s.id FROM symbol s JOIN UNNEST($2::text[], $3::text[]) \
             AS w(path, qual) ON s.path = w.path AND s.qual = w.qual WHERE s.repo = $1",
            &[&repo, &paths, &quals],
        )?
        .iter()
        .map(|r| ((r.get(0), r.get(1)), r.get(2)))
        .collect();

    let (mut commit_ids, mut syms, mut kinds) = (Vec::new(), Vec::new(), Vec::new());
    let mut froms: Vec<Option<i64>> = Vec::new();
    let (mut olds, mut news) = (Vec::new(), Vec::new());
    for c in commits {
        for ch in &c.changes {
            commit_ids.push(ids[&c.oid]);
            syms.push(symbols[&(ch.path.clone(), ch.qual.clone())]);
            kinds.push(ch.kind.name());
            froms.push(ch.from.as_ref().map(|f| symbols[f]));
            olds.push(ch.old.map(|d| digest_bytes(d).to_vec()));
            news.push(ch.new.map(|d| digest_bytes(d).to_vec()));
        }
    }
    tx.execute(
        "INSERT INTO change SELECT * FROM UNNEST($1::bigint[], $2::bigint[], $3::text[], \
         $4::bigint[], $5::bytea[], $6::bytea[])",
        &[&commit_ids, &syms, &kinds, &froms, &olds, &news],
    )?;
    Ok(())
}

fn digest(bytes: Option<Vec<u8>>) -> Result<Option<u128>> {
    bytes.map(|b| digest_from(&b)).transpose()
}

fn read_repo(c: &mut impl GenericClient, id: i64) -> Result<Repo> {
    let mut heads = Vec::new();
    for r in c.query("SELECT name, oid, squash_patch FROM head WHERE repo = $1", &[&id])? {
        heads.push(Head {
            name: r.get(0),
            oid: Oid::from_slice(r.get(1))?,
            squash_patch: digest(r.get(2))?,
        });
    }
    // Sorted here rather than in SQL: collation must not leak into digests.
    heads.sort();
    let r = c.query_one(
        "SELECT name, location, extractor, trunk_name, trunk, trunk_pinned, boundary FROM repo \
         WHERE id = $1",
        &[&id],
    )?;
    Ok(Repo {
        name: r.get(0),
        location: r.get(1),
        extractor: r.get::<_, i32>(2) as u32,
        trunk_name: r.get(3),
        trunk: r.get::<_, Option<&[u8]>>(4).map(Oid::from_slice).transpose()?,
        trunk_pinned: r.get(5),
        boundary: unpack(r.get(6))?,
        heads,
    })
}

impl Store for Postgres {
    fn generation(&mut self) -> Result<i64> {
        Ok(self.client.query_one("SELECT value FROM meta WHERE key = 'generation'", &[])?.get(0))
    }

    fn lock(&self) -> Result<Box<dyn Guard>> {
        // Session-scoped, so it needs its own connection and dies with it.
        let mut client = connect(&self.url)?;
        client.execute("SELECT pg_advisory_lock($1)", &[&LOCK])?;
        Ok(Box::new(AdvisoryLock { _client: client }))
    }

    fn repos(&mut self) -> Result<Vec<Repo>> {
        // One snapshot: a rebuild gives a repository a new id.
        let mut tx = self
            .client
            .build_transaction()
            .isolation_level(postgres::IsolationLevel::RepeatableRead)
            .read_only(true)
            .start()?;
        let rows = tx.query("SELECT id FROM repo WHERE published", &[])?;
        let mut repos =
            rows.iter().map(|r| read_repo(&mut tx, r.get(0))).collect::<Result<Vec<_>>>()?;
        repos.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(repos)
    }

    fn commit_ids(&mut self, repo: &str) -> Result<HashMap<Oid, bool>> {
        let Some(id) = self.repo_id(repo)? else { return Ok(HashMap::new()) };
        self.client
            .query("SELECT oid, boundary FROM commits WHERE repo = $1", &[&id])?
            .iter()
            .map(|r| Ok((Oid::from_slice(r.get(0))?, r.get(1))))
            .collect()
    }

    fn file_ids(&mut self, repo: &str) -> Result<BTreeMap<String, Oid>> {
        let Some(id) = self.repo_id(repo)? else { return Ok(BTreeMap::new()) };
        self.client
            .query("SELECT path, blob FROM file WHERE repo = $1", &[&id])?
            .iter()
            .map(|r| Ok((r.get(0), Oid::from_slice(r.get(1))?)))
            .collect()
    }

    fn append(&mut self, repo: &str, commits: &[Commit]) -> Result<()> {
        let mut tx = self.client.transaction()?;
        let id = ensure_repo(&mut tx, repo)?;
        insert_commits(&mut tx, id, commits, true)?;
        tx.commit()?;
        Ok(())
    }

    fn publish(&mut self, p: &Publication) -> Result<()> {
        let mut tx = self.client.transaction()?;
        if let Some(staged_as) = &p.staged_as {
            ensure_repo(&mut tx, staged_as)?;
            tx.execute("DELETE FROM repo WHERE name = $1", &[&p.repo.name])?;
            tx.execute("UPDATE repo SET name = $2 WHERE name = $1", &[staged_as, &p.repo.name])?;
        }
        let id = ensure_repo(&mut tx, &p.repo.name)?;
        let trunk = p.repo.trunk.map(|o| o.0.to_vec());
        tx.execute(
            "UPDATE repo SET location = $2, extractor = $3, trunk_name = $4, trunk = $5, \
             trunk_pinned = $6, boundary = $7, published = TRUE WHERE id = $1",
            &[
                &id,
                &p.repo.location,
                &(p.repo.extractor as i32),
                &p.repo.trunk_name,
                &trunk,
                &p.repo.trunk_pinned,
                &pack(&p.repo.boundary),
            ],
        )?;
        tx.execute("DELETE FROM head WHERE repo = $1", &[&id])?;
        for h in &p.repo.heads {
            let squash = h.squash_patch.map(|d| digest_bytes(d).to_vec());
            tx.execute(
                "INSERT INTO head VALUES ($1, $2, $3, $4)",
                &[&id, &h.name, &&h.oid.0[..], &squash],
            )?;
        }
        tx.execute(
            "DELETE FROM file WHERE repo = $1 AND path = ANY($2)",
            &[&id, &p.removed_files],
        )?;
        let upsert = tx.prepare(
            "INSERT INTO file VALUES ($1, $2, $3, $4, $5) ON CONFLICT (repo, path) DO UPDATE SET \
             blob = EXCLUDED.blob, outline = EXCLUDED.outline, manifest = EXCLUDED.manifest",
        )?;
        for f in &p.changed_files {
            let outline = f.outline.as_ref().map(serde_json::to_string).transpose()?;
            let manifest = f.manifest.as_ref().map(serde_json::to_string).transpose()?;
            tx.execute(&upsert, &[&id, &f.path, &&f.blob.0[..], &outline, &manifest])?;
        }
        let pruned: Vec<&[u8]> = p.pruned.iter().map(|o| &o.0[..]).collect();
        tx.execute("DELETE FROM commits WHERE repo = $1 AND oid = ANY($2)", &[&id, &pruned])?;
        insert_commits(&mut tx, id, &p.replaced, false)?;
        tx.execute("UPDATE commits SET staged = FALSE WHERE repo = $1 AND staged", &[&id])?;
        tx.execute("UPDATE meta SET value = value + 1 WHERE key = 'generation'", &[])?;
        tx.commit()?;
        Ok(())
    }

    fn load(&mut self, name: &str) -> Result<Option<Snapshot>> {
        let mut tx = self
            .client
            .build_transaction()
            .isolation_level(postgres::IsolationLevel::RepeatableRead)
            .read_only(true)
            .start()?;
        let sql = "SELECT id FROM repo WHERE name = $1 AND published";
        let Some(row) = tx.query_opt(sql, &[&name])? else { return Ok(None) };
        let id: i64 = row.get(0);
        let repo = read_repo(&mut tx, id)?;

        let mut commits = Vec::new();
        let mut index = HashMap::new();
        for r in tx.query(
            "SELECT id, oid, parents, author, email, author_time, commit_time, subject, patch, \
             boundary FROM commits WHERE repo = $1 AND NOT staged ORDER BY oid",
            &[&id],
        )? {
            index.insert(r.get::<_, i64>(0), commits.len());
            commits.push(Commit {
                oid: Oid::from_slice(r.get(1))?,
                parents: unpack(r.get(2))?,
                author: r.get(3),
                email: r.get(4),
                author_time: r.get(5),
                commit_time: r.get(6),
                subject: r.get(7),
                patch: digest(r.get(8))?,
                boundary: r.get(9),
                changes: Vec::new(),
            });
        }
        let symbols: HashMap<i64, (String, String)> = tx
            .query("SELECT id, path, qual FROM symbol WHERE repo = $1", &[&id])?
            .iter()
            .map(|r| (r.get(0), (r.get(1), r.get(2))))
            .collect();
        for r in tx.query(
            "SELECT ch.commit_id, ch.symbol, ch.kind, ch.from_symbol, ch.old, ch.new \
             FROM commits c JOIN change ch ON ch.commit_id = c.id WHERE c.repo = $1 AND NOT c.staged",
            &[&id],
        )? {
            let (path, qual) = symbols[&r.get::<_, i64>(1)].clone();
            commits[index[&r.get::<_, i64>(0)]].changes.push(Change {
                path,
                qual,
                kind: kind_from(r.get(2))?,
                from: r.get::<_, Option<i64>>(3).map(|f| symbols[&f].clone()),
                old: digest(r.get(4))?,
                new: digest(r.get(5))?,
            });
        }
        commits.iter_mut().for_each(|c| c.changes.sort_unstable());
        let mut files = Vec::new();
        for r in
            tx.query("SELECT path, blob, outline, manifest FROM file WHERE repo = $1", &[&id])?
        {
            let text = |col| r.get::<_, Option<&str>>(col);
            files.push(File {
                path: r.get(0),
                blob: Oid::from_slice(r.get(1))?,
                outline: text(2).map(serde_json::from_str).transpose()?,
                manifest: text(3).map(serde_json::from_str).transpose()?,
            });
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(Some(Snapshot { repo, commits, files }))
    }

    fn remove(&mut self, repo: &str) -> Result<()> {
        let mut tx = self.client.transaction()?;
        if tx.execute("DELETE FROM repo WHERE name = $1", &[&repo])? > 0 {
            tx.execute("UPDATE meta SET value = value + 1 WHERE key = 'generation'", &[])?;
        }
        tx.commit()?;
        Ok(())
    }
}
