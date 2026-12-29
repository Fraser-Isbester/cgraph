//! The UI and its data as a directory of static files, for publishing somewhere without a
//! server. What a live page would ask for on demand is written out ahead of time.

use crate::api::{HISTORY_ROWS, MAP_NODES};
use crate::assets::FILES;
use anyhow::{Context, Result};
use cgraph_engine::atlas::Atlas;
use cgraph_engine::model::Model;
use cgraph_engine::views::{DEFAULT_HALF_LIFE, HotQuery, Lens, Level};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;

/// Details per file. One file each would be thousands of tiny requests' worth of files, one
/// file for all would be megabytes before anything shows.
const SHARD: usize = 40;

/// Places inside systems, nearest to the top first. The rest is for a live server.
const MAX_VIEWS: usize = 2_000;

pub fn export(model: &Model, out: &Path) -> Result<()> {
    let data = out.join("data");
    std::fs::create_dir_all(&data).with_context(|| format!("creating {}", data.display()))?;
    for (name, _, body) in FILES {
        let body = match *name {
            // The marker api.js looks for.
            "index.html" => String::from_utf8_lossy(body)
                .replace("<html lang=\"en\"", "<html lang=\"en\" data-static")
                .into_bytes(),
            _ => body.to_vec(),
        };
        std::fs::write(out.join(name), body)?;
    }
    forget_details(&data)?;
    let write = |name: &str, value: &dyn erased::Json| -> Result<()> {
        std::fs::write(data.join(name), value.json()?).with_context(|| format!("writing {name}"))
    };
    write("overview.json", &model.overview(DEFAULT_HALF_LIFE))?;
    write("timeline.json", &model.timeline())?;
    write("contention.json", &model.contention())?;
    write("coupling.json", &model.coupling(100, false))?;
    write("reverts.json", &model.reverts(100))?;
    for (lens_name, lens) in
        [("ci", Lens::Ci), ("dev", Lens::Dev), ("delta", Lens::Delta), ("risk", Lens::Risk)]
    {
        for (level_name, level) in
            [("symbol", Level::Symbol), ("file", Level::File), ("dir", Level::Directory)]
        {
            // Everything, because the page filters what it is given.
            let query = HotQuery { lens, level, limit: usize::MAX, ..HotQuery::default() };
            write(&format!("hot-{lens_name}-{level_name}.json"), &model.hot(&query))?;
        }
    }
    write("map.json", &model.map(MAP_NODES))?;
    // Without the repositories, the page says so and the rest of it still works.
    let (brief, places, views) = match Atlas::of_model(model, None) {
        Ok(atlas) => (Some(atlas.brief()), atlas.places(), atlas.views(MAX_VIEWS)),
        Err(e) => {
            eprintln!("systems are left out: {e:#}");
            (None, Vec::new(), Vec::new())
        }
    };
    write("brief.json", &brief)?;
    write("places.json", &places)?;
    let scopes: Vec<&String> = views.iter().map(|(scope, _)| scope).collect();
    write("systems-ids.json", &scopes)?;
    for (i, shard) in views.chunks(SHARD).enumerate() {
        let shard: BTreeMap<&String, _> = shard.iter().map(|(id, view)| (id, view)).collect();
        write(&format!("systems-{i}.json"), &shard)?;
    }
    let details = model.details(DEFAULT_HALF_LIFE);
    // All of them, not only those on the map: tables and search lead to the rest.
    let ids: Vec<String> = model.graph.nodes.iter().map(|n| n.id()).collect();
    for (i, shard) in ids.chunks(SHARD).enumerate() {
        let mut out = BTreeMap::new();
        for id in shard {
            let n = model.graph.find(id).context("every node can be found")?;
            out.insert(id, details.of(n, HISTORY_ROWS));
        }
        write(&format!("detail-{i}.json"), &out)?;
    }
    write("ids.json", &ids)?;
    Ok(())
}

/// Every other file is overwritten, but an earlier, larger export has shards this one will
/// not reach, and those could hold what has since been removed from the code.
fn forget_details(data: &Path) -> Result<()> {
    for entry in std::fs::read_dir(data)? {
        let path = entry?.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        let shard = name.strip_prefix("detail-").or(name.strip_prefix("systems-"));
        let number = shard.and_then(|n| n.strip_suffix(".json"));
        if number.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) {
            std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
        }
    }
    Ok(())
}

mod erased {
    use super::{Result, Serialize};

    /// Lets one closure write values of different types.
    pub trait Json {
        fn json(&self) -> Result<Vec<u8>>;
    }

    impl<T: Serialize> Json for T {
        fn json(&self) -> Result<Vec<u8>> {
            Ok(serde_json::to_vec(self)?)
        }
    }
}
