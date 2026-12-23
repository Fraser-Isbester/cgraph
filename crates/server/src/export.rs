//! The UI and its data as a directory of static files, for publishing somewhere without a
//! server. What a live page would ask for on demand is written out ahead of time.

use crate::api::{HISTORY_ROWS, MAP_NODES};
use crate::assets::FILES;
use anyhow::{Context, Result};
use cgraph_engine::model::Model;
use cgraph_engine::views::{DEFAULT_HALF_LIFE, HotQuery, Lens, Level};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;

/// Details per file. One file each would be thousands of tiny requests' worth of files, one
/// file for all would be megabytes before anything shows.
const SHARD: usize = 40;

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
            let query = HotQuery { lens, level, limit: 200, ..HotQuery::default() };
            write(&format!("hot-{lens_name}-{level_name}.json"), &model.hot(&query))?;
        }
    }
    let map = model.map(MAP_NODES);
    for (i, shard) in map.nodes.chunks(SHARD).enumerate() {
        let mut details = BTreeMap::new();
        for node in shard {
            let n = model.graph.find(&node.id).context("map nodes come from the graph")?;
            details.insert(&node.id, model.detail(n, DEFAULT_HALF_LIFE, HISTORY_ROWS));
        }
        write(&format!("detail-{i}.json"), &details)?;
    }
    write("map.json", &map)?;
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
