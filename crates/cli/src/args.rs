use cgraph_engine::model::DAY;
use cgraph_engine::views::{Lens, Level};
use clap::{Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

/// See which code is changing, from git history.
///
/// cgraph reads git history, works out which functions and types each commit really
/// changed, and links them into a graph. Everything comes from local git objects: no forge
/// API, no network.
#[derive(Debug, Parser)]
#[command(version, max_term_width = 96)]
pub struct Cli {
    /// Index to use: a file, or a postgres:// URL. Defaults to one inside the repository's
    /// .git directory
    #[arg(long, global = true, env = "CGRAPH_DB", value_name = "FILE|URL", hide_env_values = true)]
    pub db: Option<String>,
    /// Act as if started in this directory
    #[arg(short = 'C', long, global = true, value_name = "DIR")]
    pub repo: Option<PathBuf>,
    /// Print JSON
    #[arg(long, global = true)]
    pub json: bool,
    /// Answer from the index as it is, without catching up with git first
    #[arg(long, global = true)]
    pub frozen: bool,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Bring the index up to date. Other commands do this by themselves
    Index {
        /// Repositories to index. Several can share one index: add --db
        paths: Vec<PathBuf>,
        /// Name for the repository, instead of its directory's
        #[arg(long)]
        name: Option<String>,
        /// Branch to treat as trunk from now on, or `auto` to detect it again
        #[arg(long, value_name = "BRANCH")]
        trunk: Option<String>,
        /// Start over from nothing
        #[arg(long)]
        rebuild: bool,
        /// SCIP index of the repository, for links as a compiler sees them. Holds for each file
        /// until it changes
        #[arg(long, value_name = "FILE")]
        scip: Vec<PathBuf>,
        /// Then prove the result equal to a rebuild
        #[arg(long)]
        verify: bool,
    },
    /// Rank code by recent activity
    Hot {
        /// What to rank by
        #[arg(long, value_enum, default_value_t = View::Dev)]
        view: View,
        #[arg(long, value_enum, default_value_t = By::Symbol)]
        level: By,
        #[arg(short = 'n', long, default_value_t = 20)]
        limit: usize,
        /// Time for activity to lose half its weight, such as 36h, 14d or 8w
        #[arg(long, value_parser = duration, default_value = "14d")]
        half_life: u32,
        /// Look at the past: YYYY-MM-DD or Unix seconds
        #[arg(long, value_parser = moment, value_name = "WHEN")]
        as_of: Option<i64>,
        /// Only ids containing this text
        filter: Option<String>,
        /// Include unparsed, generated and vendored files
        #[arg(long)]
        all: bool,
    },
    /// Summarise the whole index
    Status {
        #[arg(long, value_parser = duration, default_value = "14d")]
        half_life: u32,
    },
    /// Everything known about one symbol, file or directory
    Show {
        /// An id, or the end of one: `Server.run`, `src/main.rs`
        symbol: String,
        #[arg(long, value_parser = duration, default_value = "14d")]
        half_life: u32,
    },
    /// What a change to a symbol could affect
    Graph {
        /// An id, or the end of one
        symbol: String,
        #[arg(short, long, default_value_t = 2)]
        depth: u32,
        /// Follow what it uses, instead of what uses it
        #[arg(long)]
        uses: bool,
        #[arg(short = 'n', long, default_value_t = 100)]
        limit: usize,
        #[arg(long, value_enum, default_value_t = GraphFormat::Tree)]
        format: GraphFormat,
    },
    /// Branches changing the same code at the same time
    Contention {
        #[arg(short = 'n', long, default_value_t = 20)]
        limit: usize,
    },
    /// How work reaches trunk
    Flow,
    /// Work that was undone, found by content
    Reverts {
        #[arg(short = 'n', long, default_value_t = 20)]
        limit: usize,
    },
    /// Files that change together
    Coupling {
        #[arg(short = 'n', long, default_value_t = 20)]
        limit: usize,
        /// Only pairs with no visible dependency between them
        #[arg(long)]
        hidden: bool,
    },
    /// List the systems in some repositories, and what else is in them
    ///
    /// Reads git directly, so nothing has to be indexed first. New, and its JSON may still change.
    Systems {
        /// Repositories, or folders of them
        paths: Vec<PathBuf>,
        /// Include examples, tests and tools
        #[arg(long)]
        all: bool,
        #[arg(short = 'n', long, default_value_t = 50)]
        limit: usize,
    },
    /// Follow what runs back to the code it runs
    ///
    /// Reads Kubernetes, Helm, Kustomize, Compose and Terraform files, finds what builds each image, and
    /// says where the trail ends when it does. New, and its JSON may still change.
    Wiring {
        /// Repositories, or folders of them
        paths: Vec<PathBuf>,
        /// Include examples, tests and tools
        #[arg(long)]
        all: bool,
        /// Show how each link was made
        #[arg(long)]
        why: bool,
        /// Only what could not be followed
        #[arg(long)]
        unresolved: bool,
    },
    /// Say where to start: what to read first, what to be careful with, what not to believe
    ///
    /// Picks the systems that explain the most and the files in them to open, each with the reason;
    /// the files most likely to need fixes, code that much relies on and nobody active knows, and
    /// documents that mention what is gone. New, and its JSON may still change.
    Brief {
        /// Repositories, or folders of them
        paths: Vec<PathBuf>,
    },
    /// Show how systems fit together: who uses whom, and how that is known
    ///
    /// Reads imports, gRPC contracts, the addresses that services are configured with, and commits
    /// that changed several systems. New, and its JSON may still change.
    Map {
        /// Repositories, or folders of them
        paths: Vec<PathBuf>,
        /// Look inside one place, written `repository:directory`
        #[arg(long = "in", value_name = "PLACE")]
        inside: Option<String>,
        /// Include examples, tests and tools
        #[arg(long)]
        all: bool,
        /// Show what each link rests on
        #[arg(long)]
        why: bool,
    },
    /// Check the index: its invariants, and that a rebuild gives the same result
    Verify {
        /// Skip the rebuild
        #[arg(long)]
        quick: bool,
    },
    /// Browse the index in a web page
    #[cfg(feature = "serve")]
    Serve {
        #[arg(long, default_value = "127.0.0.1")]
        host: std::net::IpAddr,
        #[arg(short, long, default_value_t = 7420)]
        port: u16,
        /// Host name to answer to, besides localhost and plain addresses
        #[arg(long, value_name = "NAME")]
        allow_host: Vec<String>,
        /// Do not follow new commits
        #[arg(long)]
        no_watch: bool,
    },
    /// Write the web page and its data as static files
    #[cfg(feature = "serve")]
    Export { dir: PathBuf },
    /// Answer questions from a coding agent, over stdio (Model Context Protocol)
    Mcp,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum View {
    /// Trunk only
    Ci,
    /// Every branch
    Dev,
    /// Only what has not reached trunk
    Delta,
    /// Every branch, weighted by how much depends on it
    Risk,
}

impl From<View> for Lens {
    fn from(v: View) -> Lens {
        match v {
            View::Ci => Lens::Ci,
            View::Dev => Lens::Dev,
            View::Delta => Lens::Delta,
            View::Risk => Lens::Risk,
        }
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum By {
    Symbol,
    File,
    Dir,
}

impl From<By> for Level {
    fn from(b: By) -> Level {
        match b {
            By::Symbol => Level::Symbol,
            By::File => Level::File,
            By::Dir => Level::Directory,
        }
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum GraphFormat {
    Tree,
    Dot,
    Mermaid,
}

pub fn duration(text: &str) -> Result<u32, String> {
    let bad = || format!("{text:?} is not a duration (try 36h, 14d or 8w)");
    let split = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
    let (count, unit) = text.split_at(split);
    let unit: u32 = match unit {
        "h" => 3600,
        "d" | "" => DAY as u32,
        "w" => 7 * DAY as u32,
        _ => return Err(bad()),
    };
    let count: u32 = count.parse().map_err(|_| bad())?;
    count.checked_mul(unit).filter(|s| *s > 0).ok_or_else(bad)
}

pub fn moment(text: &str) -> Result<i64, String> {
    if let Ok(seconds) = text.parse::<i64>() {
        return Ok(seconds);
    }
    let bad = || format!("{text:?} is not a date (try 2025-06-30)");
    let parts: Vec<i64> =
        text.split('-').map(|p| p.parse().map_err(|_| bad())).collect::<Result<_, _>>()?;
    let [year, month, day] = parts[..] else { return Err(bad()) };
    if !(1970..=9999).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return Err(bad());
    }
    let start = days_from_civil(year, month, day) * DAY;
    // The 31st of February comes back as a day in March.
    if date(start) != format!("{year:04}-{month:02}-{day:02}") {
        return Err(bad());
    }
    // End of that day, UTC: "as of the 30th" includes the 30th.
    Ok(start + DAY - 1)
}

/// Howard Hinnant's algorithm.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The inverse, as `YYYY-MM-DD`.
pub fn date(seconds: i64) -> String {
    let z = seconds.div_euclid(DAY) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_line_is_consistent() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }

    #[test]
    fn durations() {
        assert_eq!(duration("14d"), Ok(14 * 86_400));
        assert_eq!(duration("36h"), Ok(36 * 3600));
        assert_eq!(duration("2"), Ok(2 * 86_400));
        for bad in ["", "0d", "5m", "-1d", "99999999w", "d"] {
            assert!(duration(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn dates_round_trip() {
        assert_eq!(moment("1970-01-01"), Ok(86_399));
        assert_eq!(moment("2024-02-29").map(date).as_deref(), Ok("2024-02-29"));
        for day in (0..60_000).step_by(37) {
            let text = date(day * DAY);
            assert_eq!(moment(&text), Ok((day + 1) * DAY - 1), "{text}");
        }
        for wrong in ["2024-13-01", "2025-02-29", "2025-02-31", "2025-04-31", "2025-00-10"] {
            assert!(moment(wrong).is_err(), "{wrong}");
        }
        assert!(moment("yesterday").is_err());
    }
}
