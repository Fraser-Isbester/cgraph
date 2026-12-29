use crate::App;
use axum::Router;
use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use cgraph_core::graph::Direction;
use cgraph_engine::atlas::Atlas;
use cgraph_engine::model::{DAY, Model};
use cgraph_engine::views::{HotQuery, Lens, Level};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;
use tokio_stream::{Stream, StreamExt, wrappers::WatchStream};

const GENERATION: header::HeaderName = header::HeaderName::from_static("x-cgraph-generation");
const MAX_ROWS: usize = 1_000;
pub const MAP_NODES: usize = 50_000;
pub const HISTORY_ROWS: usize = 60;

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/overview", get(overview))
        .route("/api/map", get(map))
        .route("/api/systems", get(systems))
        .route("/api/places", get(places))
        .route("/api/brief", get(brief))
        .route("/api/hot", get(hot))
        .route("/api/detail", get(detail))
        .route("/api/source", get(source))
        .route("/api/neighborhood", get(neighborhood))
        .route("/api/search", get(search))
        .route("/api/timeline", get(timeline))
        .route("/api/contention", get(contention))
        .route("/api/coupling", get(coupling))
        .route("/api/reverts", get(reverts))
        .route("/api/events", get(events))
}

/// Every endpoint's parameters. Unknown ones are ignored.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Params {
    id: String,
    q: String,
    lens: Option<String>,
    level: Option<String>,
    direction: Option<String>,
    half_life_days: Option<f64>,
    as_of: Option<i64>,
    depth: Option<u32>,
    limit: Option<usize>,
    hidden: bool,
    all: bool,
}

impl Params {
    fn half_life(&self) -> u32 {
        let days = self.half_life_days.filter(|d| d.is_finite()).unwrap_or(14.0);
        (days.clamp(0.04, 3650.0) * DAY as f64) as u32
    }

    fn limit(&self, default: usize) -> usize {
        self.limit.unwrap_or(default).min(MAX_ROWS)
    }
}

enum Failure {
    BadRequest(anyhow::Error),
    NotFound(anyhow::Error),
    Internal,
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let (status, message) = match self {
            Failure::BadRequest(e) => (StatusCode::BAD_REQUEST, format!("{e:#}")),
            Failure::NotFound(e) => (StatusCode::NOT_FOUND, format!("{e:#}")),
            Failure::Internal => (StatusCode::INTERNAL_SERVER_ERROR, "internal error".into()),
        };
        json(status, &serde_json::json!({ "error": message }))
    }
}

fn json(status: StatusCode, value: &impl Serialize) -> Response {
    match serde_json::to_vec(value) {
        Ok(body) => (status, [(header::CONTENT_TYPE, "application/json")], body).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// Views scan the whole model, so they run off the async threads.
async fn answer<T: Serialize + Send + 'static>(
    app: Arc<App>,
    view: impl FnOnce(&Model) -> Result<T, Failure> + Send + 'static,
) -> Result<Response, Failure> {
    let (generation, model) = app.model();
    let work = move || view(&model).map(|v| json(StatusCode::OK, &v));
    let mut response = tokio::task::spawn_blocking(work).await.map_err(|_| Failure::Internal)??;
    // Lets a page tell whether what it holds is older than the first event it hears.
    response.headers_mut().insert(GENERATION, generation.into());
    Ok(response)
}

type Reply = Result<Response, Failure>;
type Ctx = State<Arc<App>>;

async fn overview(State(app): Ctx, Query(p): Query<Params>) -> Reply {
    answer(app, move |m| Ok(m.overview(p.half_life()))).await
}

async fn map(State(app): Ctx, Query(p): Query<Params>) -> Reply {
    answer(app, move |m| Ok(m.map(p.limit.unwrap_or(MAP_NODES).clamp(1, MAP_NODES)))).await
}

async fn systems(State(app): Ctx, Query(p): Query<Params>) -> Reply {
    from_atlas(app, move |atlas| {
        let scope = Some(p.id.as_str()).filter(|id| !id.is_empty());
        atlas.view(scope, p.all).map_err(Failure::NotFound)
    })
    .await
}

async fn places(State(app): Ctx) -> Reply {
    from_atlas(app, |atlas| Ok(atlas.places())).await
}

async fn brief(State(app): Ctx) -> Reply {
    from_atlas(app, |atlas| Ok(atlas.brief())).await
}

/// The same as [`answer`], for what is read from the repositories and not from the index.
async fn from_atlas<T: Serialize + Send + 'static>(
    app: Arc<App>,
    view: impl FnOnce(&Atlas) -> Result<T, Failure> + Send + 'static,
) -> Reply {
    let (generation, atlas) = app.atlas().await;
    let atlas = atlas.map_err(|e| Failure::NotFound(anyhow::anyhow!(e)))?;
    let work = move || view(&atlas).map(|v| json(StatusCode::OK, &v));
    let mut response = tokio::task::spawn_blocking(work).await.map_err(|_| Failure::Internal)??;
    response.headers_mut().insert(GENERATION, generation.into());
    Ok(response)
}

async fn hot(State(app): Ctx, Query(p): Query<Params>) -> Reply {
    let query = HotQuery {
        lens: Lens::parse(p.lens.as_deref().unwrap_or("dev")).map_err(Failure::BadRequest)?,
        level: Level::parse(p.level.as_deref().unwrap_or("symbol")).map_err(Failure::BadRequest)?,
        limit: p.limit(100),
        half_life: p.half_life(),
        as_of: p.as_of,
        filter: p.q.clone(),
        everything: false,
    };
    answer(app, move |m| Ok(m.hot(&query))).await
}

async fn detail(State(app): Ctx, Query(p): Query<Params>) -> Reply {
    answer(app, move |m| {
        let n = m.find(&p.id).map_err(Failure::NotFound)?;
        Ok(m.detail(n, p.half_life(), p.limit(HISTORY_ROWS)))
    })
    .await
}

async fn source(State(app): Ctx, Query(p): Query<Params>) -> Reply {
    answer(app, move |m| {
        let n = m.find(&p.id).map_err(Failure::NotFound)?;
        m.source(n, p.half_life())
            .ok_or_else(|| Failure::NotFound(anyhow::anyhow!("no source to show for {}", p.id)))
    })
    .await
}

async fn neighborhood(State(app): Ctx, Query(p): Query<Params>) -> Reply {
    let direction = match p.direction.as_deref().unwrap_or("dependents") {
        "dependents" => Direction::Dependents,
        "dependencies" => Direction::Dependencies,
        other => return Err(Failure::BadRequest(anyhow::anyhow!("unknown direction {other:?}"))),
    };
    answer(app, move |m| {
        let n = m.find(&p.id).map_err(Failure::NotFound)?;
        Ok(m.neighborhood(n, direction, p.depth.unwrap_or(2).min(16), p.limit(200)))
    })
    .await
}

async fn search(State(app): Ctx, Query(p): Query<Params>) -> Reply {
    answer(app, move |m| {
        let found = if p.q.trim().is_empty() { vec![] } else { m.search(p.q.trim()) };
        let ids: Vec<String> =
            found.iter().take(p.limit(20)).map(|&n| m.graph.node(n).id()).collect();
        Ok(ids)
    })
    .await
}

async fn timeline(State(app): Ctx) -> Reply {
    answer(app, |m| Ok(m.timeline())).await
}

async fn contention(State(app): Ctx) -> Reply {
    answer(app, |m| {
        let mut c = m.contention();
        c.overlaps.truncate(MAX_ROWS);
        c.crossings.truncate(MAX_ROWS);
        c.branches.truncate(MAX_ROWS);
        Ok(c)
    })
    .await
}

async fn coupling(State(app): Ctx, Query(p): Query<Params>) -> Reply {
    answer(app, move |m| Ok(m.coupling(p.limit(100), p.hidden))).await
}

async fn reverts(State(app): Ctx, Query(p): Query<Params>) -> Reply {
    answer(app, move |m| Ok(m.reverts(p.limit(100)))).await
}

async fn events(
    State(app): Ctx,
) -> Sse<impl Stream<Item = Result<Event, std::convert::Infallible>>> {
    let ticks = WatchStream::new(app.tick.subscribe())
        .map(|t| Ok(Event::default().data(serde_json::to_string(&t).unwrap_or_default())));
    let first = app.first.is_some();
    let indexing = WatchStream::new(app.indexing.subscribe()).filter(move |_| first).map(|t| {
        let data = serde_json::to_string(&t).unwrap_or_default();
        Ok(Event::default().event("indexing").data(data))
    });
    Sse::new(ticks.merge(indexing)).keep_alive(KeepAlive::new().interval(Duration::from_secs(20)))
}
