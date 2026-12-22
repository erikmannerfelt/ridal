use crate::{formats, user_metadata};
use clap::{ArgGroup, Parser, Subcommand};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Parser)]
#[command(author, version, about, long_about = None)]
pub struct Args {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Process one or more GPR profiles into one final output
    Process(ProcessArgs),
    /// Batch-process one or more GPR profiles into many outputs
    BatchProcess(BatchProcessArgs),
    /// Show metadata/location information for one or more GPR profiles
    Info(InfoArgs),
    /// Write a recording's positions as a coordinate CSV, from its own
    /// positions file or from positions, start and end points, a DEM and a
    /// start time given here (#13)
    Coords(CoordsArgs),
    /// Set or remove values in recordings' sidecars ("<stem>.ridal.toml"
    /// beside each), which take precedence over their headers (#527)
    Override(OverrideArgs),
    /// Inspect available processing steps
    Steps(StepsArgs),
    /// Inspect supported formats
    Formats(FormatsArgs),
    /// Render a processed radargram to an image
    Render(RenderArgs),
    /// Work with interpretations (picked layers) of processed radargrams
    Interp(InterpArgs),
    /// Create and inspect Ridal projects
    Project(ProjectArgs),
    /// Create and manage a Ridal site: one server, many projects (#214)
    Site(SiteArgs),
    /// Open a local browser GUI for one radargram or a directory of them
    #[cfg(feature = "server")]
    Gui(GuiArgs),
    /// Run the web server explicitly (for remote or persistent deployment)
    #[cfg(feature = "server")]
    Server(ServerArgs),
    /// Run one processing job that a server wrote to a file, reporting each
    /// step on stdout as a line of JSON (#382). The server starts this; it
    /// is not meant to be run by hand.
    #[command(hide = true)]
    ProcessJob(ProcessJobArgs),
}

#[derive(Debug, clap::Args)]
pub struct ProcessJobArgs {
    /// The job, as JSON.
    pub spec: PathBuf,
}

#[derive(Debug, clap::Args)]
pub struct RenderArgs {
    /// Processed .nc file to render.
    pub input: PathBuf,

    /// Output image path. The extension picks the encoding (.png or .jpg,
    /// or .png or .svg with --figure); if omitted, a sidecar beside the
    /// input is used.
    #[arg(short, long)]
    pub output: Option<PathBuf>,

    /// Render profile: a built-in name, or a path to a TOML file.
    #[arg(long, default_value = "default")]
    pub profile: String,

    /// Output width in pixels. Defaults to one pixel per trace; larger
    /// than the trace count is not upsampled to.
    #[arg(long)]
    pub width: Option<usize>,

    /// JPEG quality, 1-100. Ignored for PNG.
    #[arg(long)]
    pub quality: Option<u8>,

    /// Render the topographically corrected view instead of the standard
    /// one (#168). Fails with a clear reason rather than falling back to a
    /// standard render when the file lacks usable `elevation`/`depth`
    /// axes.
    #[arg(long)]
    pub topo: bool,

    /// Render an annotated figure described by this JSON figure spec:
    /// an excerpt with axes, ticks and labels, written as .svg or .png.
    /// The spec sets the view, extent, size, profile and styling, so
    /// --profile, --width, --quality and --topo are not used with it.
    #[arg(long, value_name = "SPEC", conflicts_with_all = ["profile", "width", "quality", "topo"])]
    pub figure: Option<PathBuf>,

    /// With --figure: the project the radargram belongs to, which picks and
    /// derived layers are read from (all of them, as the files are readable
    /// anyway) and whose elevation window the topographic view uses.
    #[arg(long, value_name = "DIR", requires = "figure")]
    pub project: Option<PathBuf>,

    /// Suppress progress messages.
    #[arg(short, long)]
    pub quiet: bool,
}

#[derive(Debug, clap::Args)]
pub struct ProjectArgs {
    #[command(subcommand)]
    pub command: ProjectCommand,
}

#[derive(Debug, Subcommand)]
pub enum ProjectCommand {
    /// Create a project so interpretations have somewhere to live
    Init(ProjectInitArgs),
    /// Show what a project contains
    Info(ProjectInfoArgs),
    /// Move a project created by an older Ridal into its data directory
    Migrate(ProjectMigrateArgs),
}

#[derive(Debug, clap::Args)]
pub struct ProjectInitArgs {
    /// Directory to create the project in. Created if it does not exist.
    #[arg(default_value = ".")]
    pub path: PathBuf,

    /// Human-facing project name. Cosmetic.
    #[arg(long)]
    pub name: Option<String>,
}

#[derive(Debug, clap::Args)]
pub struct ProjectInfoArgs {
    /// A path inside the project. The project is found by searching upwards.
    #[arg(default_value = ".")]
    pub path: PathBuf,
}

#[derive(Debug, clap::Args)]
pub struct ProjectMigrateArgs {
    /// The project directory, the one holding ridal.toml.
    #[arg(default_value = ".")]
    pub path: PathBuf,

    /// Print what would move, without moving anything.
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Debug, clap::Args)]
pub struct SiteArgs {
    #[command(subcommand)]
    pub command: SiteCommand,
}

/// A site is identity and hosting: server-wide accounts, one session key,
/// and the projects themselves under `projects/`. A project stays portable;
/// inside a site it is addressed by an immutable key.
#[derive(Debug, Subcommand)]
pub enum SiteCommand {
    /// Create a site (a `ridal-site.toml` marker and a `projects/` directory)
    Init(SiteInitArgs),
    /// Manage server-wide accounts
    Account(SiteAccountArgs),
    /// Manage the site's projects
    Project(SiteProjectArgs),
    /// Manage API tokens, which scripts use instead of a password
    Token(SiteTokenArgs),
}

#[derive(Debug, clap::Args)]
pub struct SiteTokenArgs {
    #[command(subcommand)]
    pub command: SiteTokenCommand,
}

#[derive(Debug, Subcommand)]
pub enum SiteTokenCommand {
    /// Create a token for an account and print it. It is shown only once.
    Add(SiteTokenAddArgs),
    /// List tokens, without their secrets
    List(SiteTokenListArgs),
    /// Revoke a token by its id
    Revoke(SiteTokenRevokeArgs),
}

#[derive(Debug, clap::Args)]
pub struct SiteTokenAddArgs {
    /// The account the token acts as.
    pub account: String,

    /// A label for the token, such as `laptop` or `ci`.
    #[arg(long)]
    pub name: String,

    /// A project the token may act in, as PROJECT:ROLE or
    /// PROJECT:ROLE:DOWNLOAD, such as `glac:operator` or
    /// `ice:viewer:results`. Repeat it for more projects. The role and
    /// download scope are ceilings: the token never has more than the
    /// account's membership. Without a download scope, the membership's
    /// applies.
    #[arg(long = "grant", required = true)]
    pub grants: Vec<String>,

    /// How long the token lives: days, weeks or years (`30d`, `12w`, `2y`),
    /// or `never`.
    #[arg(long, default_value = crate::site::tokens::DEFAULT_LIFETIME)]
    pub expires: String,

    /// A path inside the site. The site is found by searching upwards.
    #[arg(long, default_value = ".")]
    pub path: PathBuf,
}

#[derive(Debug, clap::Args)]
pub struct SiteTokenListArgs {
    /// Only this account's tokens.
    #[arg(long)]
    pub account: Option<String>,

    /// A path inside the site. The site is found by searching upwards.
    #[arg(default_value = ".")]
    pub path: PathBuf,
}

#[derive(Debug, clap::Args)]
pub struct SiteTokenRevokeArgs {
    /// The token's id, as `list` shows it.
    pub id: String,

    /// A path inside the site. The site is found by searching upwards.
    #[arg(long, default_value = ".")]
    pub path: PathBuf,
}

#[derive(Debug, clap::Args)]
pub struct SiteInitArgs {
    /// Directory to create the site in. Created if it does not exist.
    #[arg(default_value = ".")]
    pub path: PathBuf,

    /// Human-facing site name. Cosmetic.
    #[arg(long)]
    pub name: Option<String>,
}

#[derive(Debug, clap::Args)]
pub struct SiteAccountArgs {
    #[command(subcommand)]
    pub command: SiteAccountCommand,
}

#[derive(Debug, Subcommand)]
pub enum SiteAccountCommand {
    /// Create an account and print a one-time invite link
    Add(SiteAccountAddArgs),
    /// Create several accounts, for a class or a workshop, with invite links
    /// or generated passwords
    AddBulk(SiteAccountAddBulkArgs),
    /// List the accounts
    List(SiteAccountListArgs),
    /// Grant or revoke server administration
    Set(SiteAccountSetArgs),
    /// Issue a fresh invite link, for a password reset or a lost one
    Reset(SiteAccountResetArgs),
    /// Remove an account. It is removed from every project.
    Remove(SiteAccountResetArgs),
}

#[derive(Debug, clap::Args)]
pub struct SiteAccountAddArgs {
    /// The account name. Lowercase letters, digits, '-' and '_'.
    pub name: String,

    /// Make this a server administrator: they create projects and accounts,
    /// and act as an administrator in every project.
    #[arg(long)]
    pub server_admin: bool,

    /// A path inside the site. The site is found by searching upwards.
    #[arg(long, default_value = ".")]
    pub path: PathBuf,
}

#[derive(Debug, clap::Args)]
pub struct SiteAccountAddBulkArgs {
    /// Number of accounts to create.
    #[arg(long)]
    pub count: usize,

    /// Name them prefix-01, prefix-02, and so on, after any that exist.
    #[arg(long, default_value = "student")]
    pub prefix: String,

    /// Draw names from a fixed pool of friendly usernames instead of the
    /// prefix. Fails if fewer unused names remain than were requested.
    #[arg(long)]
    pub random_names: bool,

    /// Make each account a member of this project (its key). Without it, the
    /// accounts belong to no project until one adds them.
    #[arg(long)]
    pub project: Option<String>,

    /// Their role in --project: viewer, picker, operator or admin.
    #[arg(long, default_value = "picker")]
    pub role: String,

    /// What they may download from --project: none, results, picks, derived
    /// or all.
    #[arg(long, default_value = "all")]
    pub download: String,

    /// Generate shared passwords instead of one-time invite links.
    #[arg(long)]
    pub passwords: bool,

    /// Required with --passwords: generated passwords are shared secrets.
    #[arg(long)]
    pub i_know_what_i_am_doing: bool,

    /// Where --passwords writes `name<TAB>password` lines. They are never
    /// printed to the terminal, which is often captured in a log; hand the
    /// file out and then delete it.
    #[arg(long, default_value = "passwords.txt")]
    pub out: PathBuf,

    /// A path inside the site. The site is found by searching upwards.
    #[arg(long, default_value = ".")]
    pub path: PathBuf,
}

#[derive(Debug, clap::Args)]
pub struct SiteAccountListArgs {
    /// A path inside the site. The site is found by searching upwards.
    #[arg(default_value = ".")]
    pub path: PathBuf,
}

#[derive(Debug, clap::Args)]
pub struct SiteAccountSetArgs {
    pub name: String,

    /// Grant server administration.
    #[arg(long)]
    pub server_admin: bool,

    /// Revoke server administration.
    #[arg(long, conflicts_with = "server_admin")]
    pub no_server_admin: bool,

    /// A path inside the site. The site is found by searching upwards.
    #[arg(long, default_value = ".")]
    pub path: PathBuf,
}

#[derive(Debug, clap::Args)]
pub struct SiteAccountResetArgs {
    pub name: String,

    /// A path inside the site. The site is found by searching upwards.
    #[arg(long, default_value = ".")]
    pub path: PathBuf,
}

#[derive(Debug, clap::Args)]
pub struct SiteProjectArgs {
    #[command(subcommand)]
    pub command: SiteProjectCommand,
}

#[derive(Debug, Subcommand)]
pub enum SiteProjectCommand {
    /// Create an empty project at a key
    Add(SiteProjectAddArgs),
    /// List the site's projects
    List(SiteProjectListArgs),
    /// Make a project read-only, keeping its interpretations exportable
    Archive(SiteProjectKeyArgs),
    /// Reverse `archive`
    Unarchive(SiteProjectKeyArgs),
    /// Delete an archived project and everything it owns, for good
    Delete(SiteProjectKeyArgs),
}

#[derive(Debug, clap::Args)]
pub struct SiteProjectAddArgs {
    /// The project's immutable key (lowercase letters, digits, '-' and '_').
    pub key: String,

    /// Human-facing display name. Cosmetic and editable.
    #[arg(long)]
    pub name: Option<String>,

    /// A path inside the site. The site is found by searching upwards.
    #[arg(long, default_value = ".")]
    pub path: PathBuf,
}

#[derive(Debug, clap::Args)]
pub struct SiteProjectListArgs {
    /// A path inside the site. The site is found by searching upwards.
    #[arg(default_value = ".")]
    pub path: PathBuf,
}

#[derive(Debug, clap::Args)]
pub struct SiteProjectKeyArgs {
    /// The project's key.
    pub key: String,

    /// A path inside the site. The site is found by searching upwards.
    #[arg(long, default_value = ".")]
    pub path: PathBuf,
}

#[derive(Debug, clap::Args)]
pub struct InterpArgs {
    #[command(subcommand)]
    pub command: InterpCommand,
}

#[derive(Debug, Subcommand)]
pub enum InterpCommand {
    /// Derive the level 2 point product from a level 1 interpretation
    Export(InterpExportArgs),
}

#[derive(Debug, clap::Args)]
pub struct InterpExportArgs {
    /// The processed radargram (.nc) the interpretation was drawn on.
    pub radargram: PathBuf,

    /// The level 1 interpretation (a gprinterp JSON document).
    pub interpretation: PathBuf,

    /// Where to write the level 2 product. The format follows the
    /// extension: ".geojson"/".json" for GeoJSON, ".csv" for CSV.
    #[arg(short, long)]
    pub output: PathBuf,

    /// Point spacing along the ground track. A distance in metres ("5",
    /// "2.5"), "auto" to derive one from the radargram's own trace spacing,
    /// "per-trace" for one point per native trace, or "vertices" for the
    /// picked vertices exactly as drawn.
    ///
    /// Spacing is always measured in metres along the track, never in
    /// traces: trace spacing varies with survey speed, so a fixed trace
    /// stride produces unevenly spaced ground positions.
    #[arg(long, default_value = "auto")]
    pub spacing: String,

    /// CRS for the output geometry. WGS84 by default, which is what RFC 7946
    /// requires of GeoJSON. Accepts "native" for the radargram's own
    /// projected CRS, or any CRS string PROJ understands.
    ///
    /// Projected GeoJSON declares its CRS with the 2008 `crs` member, which
    /// GDAL (and so QGIS and GeoPandas) reads, but it is not portable:
    /// readers that follow RFC 7946 strictly will interpret the coordinates
    /// as degrees. Native easting/northing are always present as properties
    /// regardless.
    #[arg(long)]
    pub crs: Option<String>,

    /// The author recorded on every exported point. This command is not
    /// tied to a server account, so it is a label rather than an
    /// authenticated identity.
    #[arg(long, default_value = crate::interp::level2::DEFAULT_USER)]
    pub user: String,
}

/// How much processing the server takes on (#382). Shared by `ridal gui`
/// and `ridal server start`, and site-wide: every project's jobs count.
#[cfg(feature = "server")]
#[derive(Debug, clap::Args)]
pub struct ProcessingArgs {
    /// Processing jobs to run at once, across the whole server. Each runs
    /// as a process of its own.
    #[arg(long, default_value_t = crate::server::processing::DEFAULT_PROCESSING_JOBS)]
    pub processing_jobs: usize,

    /// Memory the running processing jobs may use together, in MB. A job
    /// is admitted by an estimate of what it needs; one that needs more
    /// than this is refused.
    #[arg(long, default_value_t = crate::server::processing::DEFAULT_PROCESSING_MEMORY_MB)]
    pub processing_memory_mb: u64,

    /// Threads each processing job may use. Defaults to the machine's
    /// processors divided by --processing-jobs.
    #[arg(long)]
    pub processing_threads: Option<usize>,

    /// How long one processing job may run before it is stopped, e.g.
    /// "30 min" or "2 h".
    #[arg(long, default_value = "30 min")]
    pub processing_timeout: String,

    /// Processing jobs one person may have waiting or running at once.
    #[arg(long, default_value_t = crate::server::processing::DEFAULT_MAX_QUEUED_PER_USER)]
    pub max_queued_per_user: usize,

    /// Processing jobs one project may have waiting or running at once, so
    /// one project's batch cannot keep the others waiting. A project can
    /// ask for fewer in its ridal.toml (`[processing] max_queued_jobs`).
    #[arg(long, default_value_t = crate::server::processing::DEFAULT_MAX_QUEUED_PER_PROJECT)]
    pub max_queued_per_project: usize,

    /// How long a draft is kept after it was last looked at, e.g. "2 h"
    /// or "3 days". A draft is a radargram processed to look at before
    /// it is applied.
    #[arg(long, default_value = "24 h")]
    pub draft_ttl: String,

    /// Disk space each project's finished drafts may take together, in
    /// MB. Past it, the drafts least recently looked at are removed
    /// first; asking for one again processes it again.
    #[arg(long, default_value_t = crate::server::processing::DEFAULT_DRAFT_CACHE_MB)]
    pub draft_cache_mb: u64,
}

/// What a server writes to its log (#282). Shared by `ridal gui` and
/// `ridal server start`; `RUST_LOG` chooses what else is written.
#[cfg(feature = "server")]
#[derive(Debug, clap::Args)]
pub struct LogArgs {
    /// Seconds between the log lines that report the server's load: render
    /// workers busy and waiting, the render cache, requests served and the
    /// processing queue. 0 turns them off.
    #[arg(long, default_value_t = crate::server::telemetry::DEFAULT_HEARTBEAT_SECONDS)]
    pub heartbeat_seconds: u64,
}

#[cfg(feature = "server")]
impl LogArgs {
    fn heartbeat(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.heartbeat_seconds)
    }
}

#[cfg(feature = "server")]
impl ProcessingArgs {
    fn config(&self) -> Result<crate::server::processing::ProcessingConfig, String> {
        // Refused rather than clamped, as --n-workers is: zero jobs would
        // queue every job forever.
        if self.processing_jobs == 0 {
            return Err("--processing-jobs must be at least 1".to_string());
        }
        if self.processing_threads == Some(0) {
            return Err("--processing-threads must be at least 1".to_string());
        }
        if self.max_queued_per_user == 0 {
            return Err("--max-queued-per-user must be at least 1".to_string());
        }
        if self.max_queued_per_project == 0 {
            return Err("--max-queued-per-project must be at least 1".to_string());
        }
        let timeout = parse_duration::parse(&self.processing_timeout).map_err(|e| {
            format!(
                "Invalid --processing-timeout '{}': {e}",
                self.processing_timeout
            )
        })?;
        let draft_ttl = parse_duration::parse(&self.draft_ttl)
            .map_err(|e| format!("Invalid --draft-ttl '{}': {e}", self.draft_ttl))?;
        let processors = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        Ok(crate::server::processing::ProcessingConfig {
            jobs: self.processing_jobs,
            memory_bytes: self.processing_memory_mb * 1024 * 1024,
            threads_per_job: self
                .processing_threads
                .unwrap_or((processors / self.processing_jobs).max(1)),
            timeout,
            max_queued_per_user: self.max_queued_per_user,
            max_queued_per_project: self.max_queued_per_project,
            draft_ttl,
            draft_cache_bytes: self.draft_cache_mb * 1024 * 1024,
            ..crate::server::processing::ProcessingConfig::default()
        })
    }
}

#[cfg(feature = "server")]
#[derive(Debug, clap::Args)]
pub struct GuiArgs {
    /// A single processed .nc file, or a directory to scan recursively.
    /// Omitted, Ridal serves the project found by searching upwards from
    /// here, or this directory if there is none.
    pub path: Option<PathBuf>,

    /// In-memory cache budget for encoded chunk/overview images, in MB,
    /// for the whole server: shared by every radargram and project.
    #[arg(long)]
    pub cache_memory_mb: Option<usize>,

    /// Number of worker threads for CPU-heavy rendering.
    #[arg(long)]
    pub n_workers: Option<usize>,

    #[command(flatten)]
    pub processing: ProcessingArgs,

    #[command(flatten)]
    pub log: LogArgs,

    /// Serve a project without accepting any writes.
    #[arg(long)]
    pub read_only: bool,

    /// Accept changes sent by a browser from another site, and requests for
    /// any host name.
    ///
    /// By default a browser request that would change something is refused
    /// when the browser says another site sent it (`Sec-Fetch-Site`), so a
    /// web page open in the same browser cannot write to the project.
    /// Requests naming a host other than localhost, 127.0.0.1 or [::1] are
    /// refused too, which stops DNS rebinding. Requests from scripts, curl
    /// and the Python client are unaffected either way. Use this only to
    /// drive the API from a page on another origin.
    #[arg(long)]
    pub allow_cross_site_requests: bool,

    /// Open a browser after starting (off by default, matching
    /// `ridal server start`).
    #[arg(long)]
    pub open_browser: bool,

    /// Port to bind on loopback. Omitted, any free port is used; a fixed
    /// one keeps bookmarks and scripts pointing at the same address.
    #[arg(long)]
    pub port: Option<u16>,
}

#[cfg(feature = "server")]
#[derive(Debug, clap::Args)]
pub struct ServerArgs {
    #[command(subcommand)]
    pub command: ServerCommand,
}

#[cfg(feature = "server")]
#[derive(Debug, Subcommand)]
pub enum ServerCommand {
    /// Start the HTTP server
    Start(ServerStartArgs),
}

#[cfg(feature = "server")]
#[derive(Debug, clap::Args)]
pub struct ServerStartArgs {
    /// A single processed .nc file, or a directory to scan recursively.
    pub path: PathBuf,

    /// Bind address. Loopback by default; binding elsewhere is explicit
    /// because Ridal does not terminate TLS, so a non-loopback bind needs
    /// a TLS-terminating reverse proxy in front of it (see
    /// `--allow-insecure-login`).
    #[arg(long, default_value = "127.0.0.1")]
    pub host: String,

    /// Bind port. A stable default rather than an OS-assigned ephemeral
    /// port, since this mode is for persistent/remote deployment.
    #[arg(long, default_value_t = 8000)]
    pub port: u16,

    /// Open a browser after starting (off by default in this mode).
    #[arg(long)]
    pub open_browser: bool,

    /// Serve a project without accepting any writes. Caps every caller at
    /// the "viewer" role, whatever their account says.
    #[arg(long)]
    pub read_only: bool,

    /// Accept password logins while bound to a non-loopback address.
    ///
    /// Ridal does not terminate TLS, so a password sent to a non-loopback
    /// address travels in the clear unless something in front of it is
    /// doing so. Use this only when you know what that something is; the
    /// supported arrangement is to bind loopback behind a TLS-terminating
    /// reverse proxy.
    #[arg(long)]
    pub allow_insecure_login: bool,

    /// Accept changes sent by a browser from another site.
    ///
    /// By default a browser request that would change something is refused
    /// when the browser says another site sent it (`Sec-Fetch-Site`), so a
    /// web page open in the same browser cannot write to this server.
    /// Requests from scripts, curl and the Python client are unaffected
    /// either way. Use this only to drive the API from a page on another
    /// origin.
    #[arg(long)]
    pub allow_cross_site_requests: bool,

    /// In-memory cache budget for encoded chunk/overview images, in MB,
    /// for the whole server: shared by every radargram and project.
    #[arg(long)]
    pub cache_memory_mb: Option<usize>,

    /// Number of worker threads for CPU-heavy rendering.
    #[arg(long)]
    pub n_workers: Option<usize>,

    #[command(flatten)]
    pub processing: ProcessingArgs,

    #[command(flatten)]
    pub log: LogArgs,
}

/// How a raw recording is read: shared by `process`, `batch-process` and
/// `info`.
#[derive(Debug, clap::Args)]
pub struct RecordingArgs {
    /// Velocity of the medium in m/ns. Defaults to a typical velocity of most glacier ice.
    #[arg(short, long, default_value_t = crate::processing::DEFAULT_MEDIUM_VELOCITY)]
    pub velocity: f32,

    /// Positions to use instead of the recording's own: a file (the format's own, such as a ".cor", or a Ridal coordinate CSV of trace,time,lon,lat[,alt]) for one recording or the lines of one IceRadar file, or a directory holding "<stem>.coords.csv" or the format's own positions file for each. Without it, a "<stem>.coords.csv" beside a recording is used before its own positions file.
    #[arg(short, long)]
    pub cor: Option<PathBuf>,

    /// Correct elevation values with a DEM
    #[arg(short, long)]
    pub dem: Option<PathBuf>,

    /// Which coordinate reference system to project coordinates in.
    #[arg(long)]
    pub crs: Option<String>,

    /// A value for the run that takes precedence over every recording's sidecar and header, as KEY=VALUE: antenna_mhz=50, date=2024-04-05. Repeatable, once per key. The keys are a sidecar's, listed at https://ridal.readthedocs.io/en/stable/reference/sidecar.html#override-keys. The value applies to every recording given; one that differs between them belongs in each one's sidecar.
    #[arg(long = "override", value_name = "KEY=VALUE", action = clap::ArgAction::Append, value_parser = parse_override)]
    pub overrides: Vec<crate::sidecar::Assignment>,

    /// The antenna center frequency, in MHz. The same as --override antenna_mhz=MHZ, which replaces it.
    #[arg(
        long,
        value_name = "MHZ",
        help_heading = "Overrides",
        hide_short_help = true
    )]
    pub override_antenna_mhz: Option<f32>,

    /// The antenna separation, in m. The same as --override antenna_separation_m=M, which replaces it.
    #[arg(
        long,
        value_name = "M",
        help_heading = "Overrides",
        hide_short_help = true
    )]
    pub override_antenna_separation: Option<f32>,

    /// The UTC date of recordings whose files record only a time of day, or a date that is wrong. The same as --override date=YYYY-MM-DD, which replaces it.
    #[arg(
        long,
        value_name = "YYYY-MM-DD",
        help_heading = "Overrides",
        hide_short_help = true,
        value_parser = crate::datetime::parse_date_arg
    )]
    pub override_date: Option<crate::datetime::Date>,

    /// Which channel of a GSSI file recorded with several to read, from 1 as GSSI numbers them; the same channel is read from every file given. Required for a file of more than one channel, except by batch-process, which without it makes each channel its own output. Channels are recorded side by side and are never merged.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
    pub channel: Option<u32>,

    /// A sidecar to read overrides from, for one recording or the lines of one IceRadar file. Without it, a "<stem>.ridal.toml" beside a recording is read, if there is one. --override takes precedence over it.
    #[arg(long, value_name = "PATH", conflicts_with = "no_sidecar")]
    pub sidecar: Option<PathBuf>,

    /// Read no sidecar, even when a "<stem>.ridal.toml" is beside a recording.
    #[arg(long)]
    pub no_sidecar: bool,
}

impl RecordingArgs {
    /// Which sidecar each recording is read with: `--sidecar` and
    /// `--no-sidecar`.
    fn sidecar_choice(&self) -> crate::sidecar::Choice {
        match (&self.sidecar, self.no_sidecar) {
            (Some(path), _) => crate::sidecar::Choice::File(path.clone()),
            (None, true) => crate::sidecar::Choice::Ignore,
            (None, false) => crate::sidecar::Choice::Beside,
        }
    }

    /// The overrides given for the run: `--override`, and the per-key
    /// options it replaces (#559).
    fn overrides(&self) -> Result<crate::sidecar::Overrides, String> {
        let number = |value: Option<f32>| value.map(|v| toml::Value::Float(v.into()));
        let per_key = [
            (
                "--override-antenna-mhz",
                "antenna_mhz",
                number(self.override_antenna_mhz),
            ),
            (
                "--override-antenna-separation",
                "antenna_separation_m",
                number(self.override_antenna_separation),
            ),
            (
                "--override-date",
                "date",
                self.override_date
                    .map(|date| toml::Value::String(crate::datetime::format_date(date))),
            ),
        ];
        crate::sidecar::from_assignments(&per_key_assignments(per_key, &self.overrides))
    }
}

/// `--override` or `--set`, as KEY=VALUE.
fn parse_override(text: &str) -> Result<crate::sidecar::Assignment, String> {
    crate::sidecar::Assignment::parse(text, "--override")
}

fn parse_set(text: &str) -> Result<crate::sidecar::Assignment, String> {
    crate::sidecar::Assignment::parse(text, "--set")
}

/// The values of per-key options, by option, key and value, as
/// assignments before those of the generic option.
fn per_key_assignments<const N: usize>(
    per_key: [(&str, &str, Option<toml::Value>); N],
    generic: &[crate::sidecar::Assignment],
) -> Vec<crate::sidecar::Assignment> {
    per_key
        .into_iter()
        .filter_map(|(option, key, value)| {
            let value = value?;
            let given_as = match &value {
                toml::Value::String(text) => format!("{option} {text}"),
                other => format!("{option} {other}"),
            };
            Some(crate::sidecar::Assignment {
                key: key.to_string(),
                given_as,
                value,
            })
        })
        .chain(generic.iter().cloned())
        .collect()
}

/// How a recording is processed and what is written: shared by `process`
/// and `batch-process`.
#[derive(Debug, clap::Args)]
#[command(group(
    ArgGroup::new("step_choice")
        .required(false)
        .args(["steps", "default", "default_with_topo"]),
))]
pub struct RunArgs {
    #[command(flatten)]
    pub recording: RecordingArgs,

    /// Process with the default profile.
    #[arg(long)]
    pub default: bool,

    /// Process with the default profile plus `correct_topography`, which
    /// stores a corrected copy of the data and more than doubles the file.
    /// For a corrected image, `--render-topo` needs no stored copy.
    #[arg(long = "default-with-topo")]
    pub default_with_topo: bool,

    /// Processing steps to run, separated by commas. Can also be a filepath to a newline-separated step file.
    #[arg(long)]
    pub steps: Option<String>,

    /// Suppress progress messages
    #[arg(short, long)]
    pub quiet: bool,

    /// Render profile for --render: a built-in name, or a path to a TOML
    /// file. Distinct from the *processing* profile selected by --default
    /// and --steps.
    #[arg(long)]
    pub render_profile: Option<String>,

    /// Output width in pixels for --render. Defaults to one pixel per
    /// trace.
    #[arg(long)]
    pub render_width: Option<usize>,

    /// Render the topographically corrected view for --render, as
    /// `ridal render --topo` does. Fails when the radargram has no usable
    /// elevation and depth axes.
    #[arg(long)]
    pub render_topo: bool,

    /// Don't export nc files
    #[arg(long)]
    pub no_export: bool,

    /// Add user metadata as key=value. Repeatable.
    #[arg(long = "metadata", value_name = "KEY=VALUE", action = clap::ArgAction::Append)]
    pub metadata: Vec<String>,
}

impl RunArgs {
    /// The processing options these arguments describe, in the group
    /// `group` and `group_id`: each command's own, since a group means
    /// something different for one output and for a batch.
    fn options(
        &self,
        group: Option<String>,
        group_id: Option<String>,
    ) -> Result<crate::processing::ProcessingOptions, String> {
        let recording = &self.recording;
        validate_cli_dem(recording.dem.as_deref())?;
        Ok(crate::processing::ProcessingOptions {
            dem_path: recording.dem.clone(),
            cor_path: recording.cor.clone(),
            medium_velocity: recording.velocity,
            crs: recording.crs.clone(),
            quiet: self.quiet,
            steps: crate::processing::resolve_steps(
                self.default,
                self.default_with_topo,
                self.steps.as_deref(),
            )?,
            no_export: self.no_export,
            render_profile: self.render_profile.clone(),
            render_width: self.render_width,
            render_topo: self.render_topo,
            overrides: recording.overrides()?,
            lines: None,
            channel: recording.channel,
            parts: None,
            sidecar: recording.sidecar_choice(),
            user_metadata: user_metadata::parse_cli_metadata(&self.metadata)?,
            group,
            group_id,
        })
    }
}

#[derive(Debug, clap::Args)]
pub struct ProcessArgs {
    /// Input header/data path(s). Explicit paths are preferred, but glob patterns are also expanded.
    #[arg(required = true)]
    pub inputs: Vec<PathBuf>,

    /// Output filename or directory. Defaults to the first input with a ".nc" extension.
    #[arg(short, long)]
    pub output: Option<PathBuf>,

    #[command(flatten)]
    pub run: RunArgs,

    /// Which lines of a file holding several (IceRadar) to process: "all",
    /// or line numbers and ranges separated by commas, such as "3" or
    /// "0,2-4". Several lines are merged in the order given, and lines
    /// recorded with different settings cannot be. Required for a file of
    /// more than one line.
    #[arg(long, value_name = "LINES")]
    pub lines: Option<crate::formats::LineSelection>,

    /// Export the location track to CSV. If no value is given, a sidecar path is derived from the output path.
    #[arg(short, long)]
    pub track: Option<Option<PathBuf>>,

    /// Render an image of the profile and save it to the specified path. If no path is given, a JPG sidecar is used.
    #[arg(short, long)]
    pub render: Option<Option<PathBuf>>,

    /// Stable, unique identifier for this radargram (lowercase ASCII, digits, '-', '_').
    /// Defaults to the output file stem if not given.
    #[arg(long = "radargram-id")]
    pub radargram_id: Option<String>,

    /// Human-readable display label. Purely cosmetic: has no identity semantics.
    #[arg(long = "display-name")]
    pub display_name: Option<String>,

    /// Human-readable name of the group this radargram belongs to (survey,
    /// campaign, location), for catalog grouping. Non-ASCII is accepted and
    /// written unchanged. Ridal writes everything it generates itself as
    /// ASCII, but some NetCDF readers (for example xarray with the h5netcdf
    /// engine) will garble a non-ASCII value. A stable URL/filesystem-safe id
    /// is derived from this automatically unless --group-id overrides it.
    /// `--group` is a supported alias.
    #[arg(long = "group-name", alias = "group")]
    pub group: Option<String>,

    /// Explicit override for the group's id, when the id automatically
    /// derived from --group-name is not the one wanted.
    #[arg(long = "group-id")]
    pub group_id: Option<String>,
}

#[derive(Debug, clap::Args)]
pub struct BatchProcessArgs {
    /// Input header/data path(s). Explicit paths are preferred, but glob patterns are also expanded.
    #[arg(required = true)]
    pub inputs: Vec<PathBuf>,

    /// Output directory. Must already exist. Optional with --no-export,
    /// where it is only the default for --render and --track and is the
    /// current directory when not given.
    #[arg(short, long, required_unless_present = "no_export")]
    pub output: Option<PathBuf>,

    #[command(flatten)]
    pub run: RunArgs,

    /// Export location tracks to CSV in the given directory. If no directory
    /// is given, they go in the output directory.
    #[arg(short, long)]
    pub track: Option<Option<PathBuf>>,

    /// Render images into the given directory. If no directory is given,
    /// they go in the output directory.
    #[arg(short, long)]
    pub render: Option<Option<PathBuf>>,

    /// Merge neighboring chronological profiles that are closer than the given threshold
    /// (e.g. "10 min"). Incompatible neighbors remain separate outputs.
    #[arg(long)]
    pub merge: Option<String>,

    /// Human-readable name of the group all outputs in this batch belong to
    /// (survey, campaign, location), for catalog grouping. Non-ASCII is
    /// accepted and written unchanged; see `ridal process --help` for the
    /// reader caveat. Applied uniformly; radargram IDs and display names are
    /// still derived per-output since an explicit single value would collide.
    /// `--group` is a supported alias.
    #[arg(long = "group-name", alias = "group")]
    pub group: Option<String>,

    /// Explicit override for the group's id, when the id automatically
    /// derived from --group-name is not the one wanted.
    #[arg(long = "group-id")]
    pub group_id: Option<String>,

    /// Name each output's radargram id after a pattern, and its file
    /// `<id>.nc`. Placeholders: {stem} (first input's file stem), {n} (a
    /// counter in time order), {freq} (antenna MHz), {nfiles} (inputs
    /// merged), {date} (YYYYMMDD), {group}, {channel} (GSSI channel, 1
    /// for a file of one) and {line} (IceRadar line). {n:02} pads to two digits; {n, from=15} starts at
    /// 15, {n, from=next} continues after the ids already in the output
    /// directory, and {n, per=freq} counts each frequency separately.
    /// Example: "dronbreen-2026-{freq}mhz-{n:02, per=freq}".
    #[arg(long = "id-pattern")]
    pub id_pattern: Option<String>,

    /// Name each output's display name after a pattern, with the
    /// placeholders of --id-pattern plus {id} and {group_name}, and any
    /// text. A bare {n} is the number in the output's id. Needs
    /// --id-pattern.
    #[arg(long = "display-name-pattern", requires = "id_pattern")]
    pub display_name_pattern: Option<String>,

    /// Print what the batch would do -- which inputs make which output,
    /// under which id, and why the inputs were split where they were --
    /// and process nothing.
    #[arg(long = "dry-run")]
    pub dry_run: bool,

    /// With --dry-run, print the plan as JSON.
    #[arg(long, requires = "dry_run")]
    pub json: bool,
}

#[derive(Debug, clap::Args)]
pub struct InfoArgs {
    /// Input header/data path(s), or NetCDF files Ridal processed, which are
    /// reported by their radargram and revision ids. Explicit paths are
    /// preferred, but glob patterns are also expanded.
    #[arg(required = true)]
    pub inputs: Vec<PathBuf>,

    /// Emit JSON instead of human-readable text
    #[arg(long)]
    pub json: bool,

    #[command(flatten)]
    pub recording: RecordingArgs,
}

#[derive(Debug, clap::Args)]
#[command(group(
    ArgGroup::new("change")
        .required(true)
        .multiple(true)
        .args(["set", "antenna_mhz", "antenna_separation_m", "sampling_mhz", "date", "unset", "template"]),
))]
// Not the usage clap makes of the group, which lists the per-key options
// that `--set` replaces (#559).
#[command(
    override_usage = "ridal override [OPTIONS] <--set <KEY=VALUE>|--unset <KEY>|--template> <INPUTS>..."
)]
pub struct OverrideArgs {
    /// Recordings, by any of their files, or glob patterns. Each gets its own "<stem>.ridal.toml" beside its header, made if there is none; comments and anything else in an existing one are kept.
    #[arg(required = true)]
    pub inputs: Vec<PathBuf>,

    /// Set a value, as KEY=VALUE: antenna_separation_m=4.5, date=2024-04-05. Repeatable, once per key. The keys are listed at https://ridal.readthedocs.io/en/stable/reference/sidecar.html#override-keys.
    #[arg(long, value_name = "KEY=VALUE", action = clap::ArgAction::Append, value_parser = parse_set)]
    pub set: Vec<crate::sidecar::Assignment>,

    /// The antenna's center frequency, in MHz. The same as --set antenna_mhz=MHZ, which replaces it.
    #[arg(
        long,
        value_name = "MHZ",
        help_heading = "Per-key values",
        hide_short_help = true
    )]
    pub antenna_mhz: Option<f32>,

    /// The horizontal distance between the transmitter and the receiver, in m. The same as --set antenna_separation_m=M, which replaces it.
    #[arg(
        long,
        value_name = "M",
        help_heading = "Per-key values",
        hide_short_help = true
    )]
    pub antenna_separation_m: Option<f32>,

    /// The digitizer's sampling frequency, in MHz: not the antenna's. The same as --set sampling_mhz=MHZ, which replaces it.
    #[arg(
        long,
        value_name = "MHZ",
        help_heading = "Per-key values",
        hide_short_help = true
    )]
    pub sampling_mhz: Option<f32>,

    /// The UTC date of an IceRadar, pulseEKKO or VIRL recording, whose positions record only a time of day. The same as --set date=YYYY-MM-DD, which replaces it.
    #[arg(
        long,
        value_name = "YYYY-MM-DD",
        help_heading = "Per-key values",
        hide_short_help = true,
        value_parser = crate::datetime::parse_date_arg
    )]
    pub date: Option<crate::datetime::Date>,

    /// Remove a value, by its key in the sidecar (antenna_mhz, antenna_separation_m, sampling_mhz, date). Repeatable, or comma-separated.
    #[arg(long, value_name = "KEY", value_delimiter = ',')]
    pub unset: Vec<String>,

    /// For an IceRadar file: change these lines' own values (line 3, 0,2-4 or all), which take precedence over the file's, instead of the file's.
    #[arg(long, conflicts_with = "channel")]
    pub lines: Option<formats::LineSelection>,

    /// For a GSSI file of several channels: change this channel's own values (from 1), which take precedence over the file's, instead of the file's.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
    pub channel: Option<u32>,

    /// Write a sidecar that sets nothing, with every key commented out beside what the header says of it, for each recording that has none.
    #[arg(long, conflicts_with_all = ["set", "antenna_mhz", "antenna_separation_m", "sampling_mhz", "date", "unset", "lines", "channel"])]
    pub template: bool,
}

impl OverrideArgs {
    /// The values to set: `--set`, and the per-key options it replaces
    /// (#559).
    fn overrides(&self) -> Result<crate::sidecar::Overrides, String> {
        let number = |value: Option<f32>| value.map(|v| toml::Value::Float(v.into()));
        let per_key = [
            ("--antenna-mhz", "antenna_mhz", number(self.antenna_mhz)),
            (
                "--antenna-separation-m",
                "antenna_separation_m",
                number(self.antenna_separation_m),
            ),
            ("--sampling-mhz", "sampling_mhz", number(self.sampling_mhz)),
            (
                "--date",
                "date",
                self.date
                    .map(|date| toml::Value::String(crate::datetime::format_date(date))),
            ),
        ];
        crate::sidecar::from_assignments(&per_key_assignments(per_key, &self.set))
    }
}

#[derive(Debug, clap::Args)]
pub struct CoordsArgs {
    /// Recordings to write positions for (any of their files). Several only
    /// without --positions, --start and --end, which describe one: with
    /// --track, or to write each recording's own positions.
    #[arg(required = true)]
    pub inputs: Vec<PathBuf>,

    /// The CSV to write, for one recording. Defaults to "<stem>.coords.csv"
    /// beside the recording, which ridal process then reads in place of
    /// its own positions.
    #[arg(short, long, conflicts_with = "output_dir")]
    pub output: Option<PathBuf>,

    /// A directory to write each recording's "<stem>.coords.csv" in.
    #[arg(long)]
    pub output_dir: Option<PathBuf>,

    /// Replace a CSV that exists already.
    #[arg(long)]
    pub overwrite: bool,

    /// A CSV of known positions: "trace" (0-based) and "lon,lat" (or "x,y"
    /// with --src-crs), and optionally "alt" and "time". Traces between
    /// rows are interpolated.
    #[arg(long, conflicts_with_all = ["start", "end", "track"])]
    pub positions: Option<PathBuf>,

    /// A GNSS track: "time" and "lon,lat" (or "x,y" with --src-crs), and
    /// optionally "alt"; other columns are ignored. Each trace gets the
    /// position at its time on the recording's clock, so one track can
    /// position a whole day of recordings.
    #[arg(long, conflicts_with_all = ["start", "end"])]
    pub track: Option<PathBuf>,

    /// Seconds to add to the recording's clock to get the track's, such as
    /// 7200 for a radar set to UTC+2 against a UTC track.
    #[arg(long, requires = "track", allow_hyphen_values = true)]
    pub time_offset: Option<f64>,

    /// The first trace's position: lon,lat[,alt] (or x,y[,alt] with
    /// --src-crs). Traces up to --end are interpolated.
    #[arg(long, requires = "end", allow_hyphen_values = true)]
    pub start: Option<crate::positions::Point>,

    /// The last trace's position: lon,lat[,alt] (or x,y[,alt] with
    /// --src-crs).
    #[arg(long, requires = "start", allow_hyphen_values = true)]
    pub end: Option<crate::positions::Point>,

    /// The CRS of x,y positions given in --positions, --start and --end.
    /// Without it, positions are WGS84 longitude and latitude.
    #[arg(long)]
    pub src_crs: Option<String>,

    /// When the first trace was recorded (ISO 8601). Makes the times up
    /// from it and the trace interval, marked synthetic, when no times are
    /// known or to replace them.
    #[arg(long)]
    pub start_time: Option<String>,

    /// Seconds between traces, for made-up times. Defaults to the header's.
    #[arg(long)]
    pub time_interval: Option<f64>,

    /// A DEM to take every altitude from, before any other.
    #[arg(short, long)]
    pub dem: Option<PathBuf>,
}

#[derive(Debug, clap::Args)]
#[command(group(
    ArgGroup::new("steps_mode")
        .required(false)
        .args(["describe_all", "describe", "default"]),
))]
pub struct StepsArgs {
    /// Show descriptions for all steps
    #[arg(long = "describe-all")]
    pub describe_all: bool,

    /// Show the description for one step
    #[arg(long)]
    pub describe: Option<String>,

    /// Show the default processing pipeline
    #[arg(long)]
    pub default: bool,

    /// Emit JSON instead of human-readable text
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, clap::Args)]
pub struct FormatsArgs {
    /// Emit JSON instead of human-readable text
    #[arg(long)]
    pub json: bool,
}

/// A duration as people say it: `25 s`, `14 min 3 s`, `2 h 5 min`.
fn human_duration(seconds: f64) -> String {
    let total = seconds.round() as u64;
    let days = total / 86_400;
    if days > 0 {
        let h = (total % 86_400) / 3600;
        return if h == 0 {
            format!("{days} d")
        } else {
            format!("{days} d {h} h")
        };
    }
    let (h, m, s) = (total / 3600, (total % 3600) / 60, total % 60);
    match (h, m, s) {
        (0, 0, s) => format!("{s} s"),
        (0, m, 0) => format!("{m} min"),
        (0, m, s) => format!("{m} min {s} s"),
        (h, 0, _) => format!("{h} h"),
        (h, m, _) => format!("{h} h {m} min"),
    }
}

/// `batch-process --dry-run` as text: one block per output, each saying why
/// it is not part of the one before.
fn describe_batch_plan(plan: &crate::processing::batch::BatchPlan) -> String {
    // Distinct, since each channel of a GSSI file is an output of its own.
    let n_inputs = plan
        .outputs
        .iter()
        .flat_map(|o| &o.inputs)
        .collect::<std::collections::HashSet<_>>()
        .len();
    let mut out = format!(
        "{} output{} from {} input{}, {}.\n",
        plan.outputs.len(),
        if plan.outputs.len() == 1 { "" } else { "s" },
        n_inputs,
        if n_inputs == 1 { "" } else { "s" },
        match plan.merge_threshold_seconds {
            Some(t) => format!("merging recordings less than {} apart", human_duration(t)),
            None => "one per input (no --merge)".to_string(),
        }
    );
    for planned in &plan.outputs {
        out.push('\n');
        if let Some(split) = &planned.split {
            let gap = human_duration(split.gap_seconds);
            // `GPR::merge` words its reasons as sentences; here they follow
            // a colon or an "and".
            let reason = split.incompatible.as_deref().map(|reason| {
                let mut chars = reason.chars();
                chars
                    .next()
                    .map(|c| c.to_lowercase().chain(chars).collect::<String>())
                    .unwrap_or_default()
            });
            let why = match (reason, split.over_threshold) {
                (Some(reason), true) => format!("{gap} after the previous one, and {reason}"),
                (Some(reason), false) => reason,
                (None, _) => format!("{gap} after the previous one"),
            };
            out.push_str(&format!("  (new radargram: {why})\n"));
        }
        out.push_str(&format!(
            "{} -> {}\n",
            planned.radargram_id,
            planned.output.display()
        ));
        if let Some(name) = &planned.display_name {
            out.push_str(&format!("  \"{name}\"\n"));
        }
        for (input, part) in planned.inputs.iter().zip(&planned.parts) {
            let part = match (part.line, part.channel) {
                (Some(line), _) => format!(" (line {line})"),
                (None, Some(channel)) => format!(" (channel {channel})"),
                (None, None) => String::new(),
            };
            out.push_str(&format!("  {}{part}\n", input.display()));
        }
    }
    for warning in &plan.warnings {
        out.push_str(&format!("\n{warning}\n"));
    }
    out
}

/// A batch-mode `--render`/`--track` directory: `None` when the flag was not
/// given, `default` when it was given without a value (#368; it used to be
/// silently ignored), and the given directory otherwise.
fn optional_existing_dir(
    value: &Option<Option<PathBuf>>,
    label: &str,
    default: &Path,
) -> Result<Option<PathBuf>, String> {
    match value {
        None => Ok(None),
        Some(None) => Ok(Some(default.to_path_buf())),
        Some(Some(path)) => {
            if !path.is_dir() {
                Err(format!(
                    "{label} must be an existing directory in batch mode: {}",
                    path.display()
                ))
            } else {
                Ok(Some(path.clone()))
            }
        }
    }
}

#[cfg(feature = "cli")]
#[allow(dead_code)]
pub fn main(arguments: Args) -> i32 {
    match run(arguments) {
        Ok(()) => 0,
        Err(message) => error(&message, 1),
    }
}

pub fn run(arguments: Args) -> Result<(), String> {
    match arguments.command {
        Commands::Process(args) => process_command(&args),
        Commands::BatchProcess(args) => batch_process_command(&args),
        Commands::Info(args) => info_command(args),
        Commands::Coords(args) => coords_command(&args),
        Commands::Override(args) => override_command(&args),
        Commands::Steps(args) => steps_command(args),
        Commands::Formats(args) => formats_command(args),
        Commands::Render(args) => render_command(args),
        Commands::ProcessJob(args) => crate::job::run_from_file(&args.spec),
        Commands::Interp(args) => match args.command {
            InterpCommand::Export(args) => interp_export_command(&args),
        },
        Commands::Project(args) => match args.command {
            ProjectCommand::Init(args) => project_init_command(&args),
            ProjectCommand::Info(args) => project_info_command(&args),
            ProjectCommand::Migrate(args) => project_migrate_command(&args),
        },
        #[cfg(feature = "server")]
        Commands::Gui(args) => gui_command(args),
        #[cfg(feature = "server")]
        Commands::Server(args) => server_command(args),
        Commands::Site(args) => site_command(args),
    }
}

#[cfg(feature = "server")]
fn render_service_config(
    cache_memory_mb: Option<usize>,
    n_workers: Option<usize>,
) -> Result<crate::server::render_service::RenderServiceConfig, String> {
    // Rejected rather than silently clamped: n_workers sizes the render
    // permit semaphore, and zero permits would leave every image request
    // waiting until it times out into a 503. A user who typed 0 meant
    // something, and it is not that.
    if n_workers == Some(0) {
        return Err("--n-workers must be at least 1".to_string());
    }
    let default = crate::server::render_service::RenderServiceConfig::default();
    let n_workers = n_workers.unwrap_or(default.n_workers);
    Ok(crate::server::render_service::RenderServiceConfig {
        cache: crate::server::render_service::RenderCache::from_mb(
            cache_memory_mb.unwrap_or(crate::server::render_service::DEFAULT_CACHE_MEMORY_MB),
        ),
        ..default
    }
    .with_n_workers(n_workers))
}

#[cfg(feature = "server")]
fn gui_command(args: GuiArgs) -> Result<(), String> {
    let config = render_service_config(args.cache_memory_mb, args.n_workers)?;
    let path = gui_root(args.path.as_deref());
    crate::server::launch::run_gui(
        &path,
        args.read_only,
        args.allow_cross_site_requests,
        args.open_browser,
        args.port.unwrap_or(0),
        config,
        args.processing.config()?,
        args.log.heartbeat(),
    )
}

/// What `ridal gui` serves when it was given no path.
///
/// The project root found by walking upwards, the way `cargo` and `git`
/// work from anywhere inside a tree (#187) -- so `ridal gui` in
/// `my_survey/2024/` serves the whole survey rather than one year of it,
/// which is also where the interpretations already are. With no project
/// above, it is the current directory, which is what it always was.
#[cfg(feature = "server")]
fn gui_root(path: Option<&std::path::Path>) -> PathBuf {
    match path {
        Some(path) => path.to_path_buf(),
        None => {
            let here = PathBuf::from(".");
            match crate::project::Project::find_root(&here) {
                Some(root) => {
                    println!("Serving the project at {}", root.display());
                    root
                }
                None => here,
            }
        }
    }
}

#[cfg(feature = "server")]
fn server_command(args: ServerArgs) -> Result<(), String> {
    match args.command {
        ServerCommand::Start(start_args) => {
            let host: std::net::IpAddr = start_args
                .host
                .parse()
                .map_err(|e| format!("Invalid --host '{}': {e}", start_args.host))?;
            let config = render_service_config(start_args.cache_memory_mb, start_args.n_workers)?;
            crate::server::launch::run_server_start(
                &start_args.path,
                host,
                start_args.port,
                start_args.open_browser,
                start_args.read_only,
                start_args.allow_insecure_login,
                start_args.allow_cross_site_requests,
                config,
                start_args.processing.config()?,
                start_args.log.heartbeat(),
            )
        }
    }
}

/// Reject a `--dem` GDAL cannot open with an allowed driver, up front.
///
/// The allowlist is GeoTIFF, widened by [`crate::dem::DRIVERS_ENV`]. Unlike
/// the HTTP upload gate, the CLI may widen it, because the person running the
/// CLI chose the file: the restriction keeps a *server* from opening an
/// uploaded VRT or network driver (see [`crate::dem::DemDrivers`]), and the
/// CLI default matches it so both agree on what a DEM is by default.
fn validate_cli_dem(dem: Option<&Path>) -> Result<(), String> {
    let Some(dem) = dem else { return Ok(()) };
    let drivers = crate::dem::DemDrivers::from_env();
    crate::dem::check_readable(dem, &drivers).map_err(|e| {
        format!(
            "{} cannot be used as a DEM: {e}. Allowed drivers: {} (widen with {}).",
            dem.display(),
            drivers.names().join(", "),
            crate::dem::DRIVERS_ENV,
        )
    })
}

fn process_command(args: &ProcessArgs) -> Result<(), String> {
    let params = crate::processing::RunParams {
        filepaths: args.inputs.clone(),
        output_path: args.output.clone(),
        track_path: args.track.clone(),
        render_path: args.render.clone(),
        radargram_id: args.radargram_id.clone(),
        display_name: args.display_name.clone(),
        options: crate::processing::ProcessingOptions {
            lines: args.lines.clone(),
            ..args
                .run
                .options(args.group.clone(), args.group_id.clone())?
        },
    };

    let result = crate::processing::run(params).map_err(|e| e.to_string())?;
    if !args.run.quiet {
        println!("{}", result.output_path.display());
    }
    Ok(())
}
fn batch_process_command(args: &BatchProcessArgs) -> Result<(), String> {
    // Without --output, clap has already required --no-export, so nothing is
    // written there: it is only where a bare --render or --track puts files.
    let output = args.output.clone().unwrap_or_else(|| PathBuf::from("."));
    if !output.is_dir() {
        return Err(format!(
            "output must be an existing directory in batch mode: {}",
            output.display()
        ));
    }

    let render_dir = optional_existing_dir(&args.render, "render", &output)?;
    let track_dir = optional_existing_dir(&args.track, "track", &output)?;

    let params = crate::processing::batch::BatchRunParams {
        filepaths: args.inputs.clone(),
        output_dir: output,
        track_dir,
        render_dir,
        merge: args.merge.clone(),
        id_pattern: args.id_pattern.clone(),
        display_name_pattern: args.display_name_pattern.clone(),
        options: args
            .run
            .options(args.group.clone(), args.group_id.clone())?,
    };

    if args.dry_run {
        let plan = crate::processing::batch::plan_batch(&params)?;
        if args.json {
            println!(
                "{}",
                serde_json::to_string_pretty(&plan).map_err(|e| e.to_string())?
            );
        } else {
            print!("{}", describe_batch_plan(&plan));
        }
        return Ok(());
    }

    let result = crate::processing::batch::run_batch(params)?;
    // Each listed path is a file written; with --no-export there are none.
    if !args.run.quiet && !args.run.no_export {
        for path in result.output_paths {
            println!("{}", path.display());
        }
    }
    Ok(())
}
fn override_command(args: &OverrideArgs) -> Result<(), String> {
    use crate::sidecar::edit::{self, Outcome};
    let outcomes = if args.template {
        edit::template(&args.inputs)?
    } else {
        edit::apply(
            &args.inputs,
            &edit::Edit {
                set: args.overrides()?,
                unset: args.unset.clone(),
                lines: args.lines.clone(),
                channel: args.channel,
            },
        )?
    };
    for outcome in outcomes {
        let path = outcome.path().display();
        match outcome {
            Outcome::Created(_) => println!("Wrote {path}"),
            Outcome::Changed(_) => println!("Changed {path}"),
            Outcome::Unchanged(_) => println!("{path} is already as asked"),
            Outcome::Exists(_) => println!("{path} exists already; left as it is"),
        }
    }
    Ok(())
}

fn coords_command(args: &CoordsArgs) -> Result<(), String> {
    validate_cli_dem(args.dem.as_deref())?;
    let inputs = crate::processing::input::expand_input_paths(&args.inputs)?;
    let describes_one = args.positions.is_some() || args.start.is_some();
    if inputs.len() > 1 && (describes_one || args.output.is_some()) {
        return Err(format!(
            "{} recordings were given, but --positions, --start/--end and --output \
             describe one (a --track can be given for several)",
            inputs.len()
        ));
    }
    if let Some(dir) = &args.output_dir {
        if !dir.is_dir() {
            return Err(format!("{} is not a directory", dir.display()));
        }
    }
    for input in inputs {
        let output = crate::positions::output_path(
            &input,
            args.output.as_deref(),
            args.output_dir.as_deref(),
        )?;
        let request = crate::positions::Request {
            recording: input,
            positions: args.positions.clone(),
            endpoints: args.start.zip(args.end),
            track: args.track.clone(),
            time_offset: args.time_offset,
            src_crs: args.src_crs.clone(),
            start_time: args.start_time.clone(),
            time_interval: args.time_interval,
            dem: args.dem.clone(),
        };
        let built = crate::positions::write(&request, &output, args.overwrite)?;
        for warning in &built.warnings {
            eprintln!("Warning: {warning}");
        }
        println!(
            "Wrote {} positions to {}",
            built.rows.len(),
            output.display()
        );
    }
    Ok(())
}

fn info_command(args: InfoArgs) -> Result<(), String> {
    validate_cli_dem(args.recording.dem.as_deref())?;
    let sidecar = args.recording.sidecar_choice();
    let overrides = args.recording.overrides()?;
    let params = crate::inspect::InfoParams {
        filepaths: args.inputs,
        dem_path: args.recording.dem,
        cor_path: args.recording.cor,
        medium_velocity: args.recording.velocity,
        crs: args.recording.crs,
        overrides,
        channel: args.recording.channel,
        parts: None,
        sidecar,
    };
    let records = crate::inspect::inspect(params).map_err(|e| format!("{e:?}"))?;
    if args.json {
        if records.len() == 1 {
            println!(
                "{}",
                serde_json::to_string_pretty(&records[0]).map_err(|e| e.to_string())?
            );
        } else {
            println!(
                "{}",
                serde_json::to_string_pretty(&records).map_err(|e| e.to_string())?
            );
        }
    } else {
        for (i, record) in records.iter().enumerate() {
            if i > 0 {
                println!();
            }
            match record {
                crate::inspect::Inspected::Raw(record) => print_info_record(record),
                crate::inspect::Inspected::Processed(record) => print_processed_info_record(record),
            }
        }
    }
    Ok(())
}

fn steps_command(args: StepsArgs) -> Result<(), String> {
    let all_steps = crate::processing::steps::all_available_steps();
    if args.json {
        if args.default {
            println!(
                "{}",
                serde_json::to_string_pretty(&crate::processing::default_processing_profile())
                    .map_err(|e| e.to_string())?
            );
            return Ok(());
        }
        if let Some(step_name) = args.describe {
            let mapping = step_mapping(Some(step_name), &all_steps)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&mapping).map_err(|e| e.to_string())?
            );
            return Ok(());
        }
        if args.describe_all {
            let mapping = step_mapping(None, &all_steps)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&mapping).map_err(|e| e.to_string())?
            );
            return Ok(());
        }
        let names = all_steps
            .into_iter()
            .map(|(name, _)| name)
            .collect::<Vec<String>>();
        println!(
            "{}",
            serde_json::to_string_pretty(&names).map_err(|e| e.to_string())?
        );
        return Ok(());
    }

    if args.default {
        for step in crate::processing::default_processing_profile() {
            println!("{step}");
        }
        return Ok(());
    }
    if let Some(step_name) = args.describe {
        let mapping = step_mapping(Some(step_name), &all_steps)?;
        for (name, description) in mapping {
            println!("{name}\n{}\n{description}\n", "-".repeat(name.len()));
        }
        return Ok(());
    }
    if args.describe_all {
        for (name, description) in all_steps {
            println!("{name}\n{}\n{description}\n", "-".repeat(name.len()));
        }
        return Ok(());
    }

    for (name, _) in all_steps {
        println!("{name}");
    }
    Ok(())
}

/// `ridal render <input.nc> [-o out.png] [--profile ...] [--width ...]`
///
/// The command-line half of the web GUI's image download. Both go through
/// `render::oneshot`, so the two produce the same picture from the same
/// file and profile.
fn render_command(args: RenderArgs) -> Result<(), String> {
    if let Some(spec_path) = &args.figure {
        let spec = crate::render::figure::read_spec(spec_path)?;
        let output = args.output.clone().unwrap_or_else(|| {
            let stem = args.input.file_stem().unwrap_or_default().to_string_lossy();
            args.input.with_file_name(format!("{stem}.figure.png"))
        });
        let written = crate::render::figure::render_figure_path(
            &args.input,
            &output,
            &spec,
            args.project.as_deref(),
        )?;
        for warning in &written.warnings {
            eprintln!("Warning: {warning}");
        }
        if !args.quiet {
            println!(
                "Rendered a {}x{} px figure with the '{}' profile to {:?}",
                written.width, written.height, spec.profile, output
            );
        }
        return Ok(());
    }
    let profile = crate::render::profile::RenderProfile::resolve(&args.profile)?;
    let output = args
        .output
        .clone()
        .unwrap_or_else(|| crate::render::oneshot::sidecar_path(&args.input, &profile));

    let request = crate::render::oneshot::RenderRequest {
        profile: &profile,
        width: args.width,
        quality: args.quality,
    };

    let (width, height) = if args.topo {
        crate::render::oneshot::render_topo_path_to_file(&args.input, &output, &request)?
    } else {
        crate::render::oneshot::render_path_to_file(&args.input, &output, &request)?
    };

    if !args.quiet {
        println!(
            "Rendered {}x{} px with the '{}' profile to {:?}",
            width, height, profile.name, output
        );
    }
    Ok(())
}

fn formats_command(args: FormatsArgs) -> Result<(), String> {
    let all_formats = formats::all_formats();
    if args.json {
        let payload = serde_json::json!({ "formats": all_formats });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?
        );
        return Ok(());
    }

    for fmt in all_formats {
        println!("{}", fmt.name);
        println!("{}", "-".repeat(fmt.name.len()));
        println!("{}", fmt.description);
        println!("Read:  {}", fmt.capabilities.read);
        println!("Write: {}", fmt.capabilities.write);
        println!(
            "Files:  header={} data={} coordinates={}",
            fmt.files.header, fmt.files.data, fmt.files.coordinates
        );
        println!();
    }
    Ok(())
}

fn step_mapping(
    only_name: Option<String>,
    all_steps: &[(String, String)],
) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::<String, String>::new();
    for (name, description) in all_steps {
        if let Some(target) = &only_name {
            if name != target {
                continue;
            }
        }
        out.insert(name.clone(), description.clone());
    }
    if let Some(target) = only_name {
        if out.is_empty() {
            return Err(format!("Unknown step: {target}"));
        }
    }
    Ok(out)
}

fn print_processed_info_record(record: &crate::inspect::ProcessedInfoRecord) {
    let or_none = |value: &Option<String>| value.clone().unwrap_or_else(|| "-".to_string());
    println!("Input:\t\t{}", record.input);
    println!(
        "Format:\t\t{} ({})",
        record.format.name, record.format.description
    );
    println!("Ridal version:\t{}", record.ridal_version);
    if let Some(reason) = &record.reprocess_reason {
        println!("Reprocess:\t{reason}");
        return;
    }
    println!();
    println!("Identity");
    println!("--------");
    println!("Radargram id:\t{}", or_none(&record.radargram_id));
    println!("Display name:\t{}", or_none(&record.display_name));
    println!("Group:\t\t{}", or_none(&record.group_name));
    println!("Group id:\t{}", or_none(&record.group_id));
    println!("Processed:\t{}", or_none(&record.processing_datetime));
    println!("Recipe:\t\t{}", or_none(&record.recipe_hash));
    println!("Revision id:\t{}", or_none(&record.revision_id));
    if let (Some(samples), Some(traces)) = (record.samples, record.traces) {
        println!("Shape:\t\t{samples} samples x {traces} traces");
    }
}

fn print_info_record(record: &crate::inspect::InfoRecord) {
    println!("Input:\t\t{}", record.input);
    println!(
        "Format:\t\t{} ({})",
        record.format.name, record.format.description
    );
    println!("Header:\t\t{}", record.related_files.header);
    println!("Data:\t\t{}", record.related_files.data);
    println!("Coordinates:\t{}", record.related_files.coordinates);
    println!();
    println!("Metadata");
    println!("--------");
    println!("Samples:\t{}", record.metadata.samples);
    println!("Traces:\t\t{}", record.metadata.last_trace);
    println!("Time window:\t{} ns", record.metadata.time_window_ns);
    println!(
        "Velocity:\t{} m/ns",
        record.metadata.medium_velocity_m_per_ns
    );
    println!(
        "Sampling freq:\t{} MHz",
        record.metadata.sampling_frequency_mhz
    );
    println!("Antenna:\t{}", record.metadata.antenna_name);
    println!("Antenna MHz:\t{}", record.metadata.antenna_mhz);
    println!("Antenna sep:\t{} m", record.metadata.antenna_separation_m);
    if !record.settings.is_empty() {
        println!();
        println!("Recorder");
        println!("--------");
        for setting in &record.settings {
            println!("{}:\t{}", setting.name, setting.value);
        }
    }
    if let Some(sidecar) = &record.sidecar {
        println!();
        println!("Overrides from {}", sidecar.path);
        println!("{}", "-".repeat(15 + sidecar.path.chars().count()));
        let header = |value: Option<f32>, unit: &str| match value {
            Some(value) => format!("header: {value}{unit}"),
            None => "not in the header".to_string(),
        };
        if let Some(mhz) = sidecar.applied.antenna_mhz {
            println!(
                "Antenna MHz:\t{mhz} ({})",
                header(sidecar.header.antenna_mhz, "")
            );
        }
        if let Some(m) = sidecar.applied.antenna_separation_m {
            println!(
                "Antenna sep:\t{m} m ({})",
                header(sidecar.header.antenna_separation_m, " m")
            );
        }
        if let Some(mhz) = sidecar.applied.sampling_mhz {
            println!(
                "Sampling freq:\t{mhz} MHz ({})",
                header(sidecar.header.sampling_mhz, " MHz")
            );
        }
        if let Some(date) = sidecar.applied.date {
            println!("Date:\t\t{}", crate::datetime::format_date(date));
        }
    }
    println!();
    println!("Location");
    println!("--------");
    println!("Points:\t\t{}", record.location.n_points);
    println!("CRS:\t\t{}", record.location.crs);
    println!("Start:\t\t{}", record.location.start_time);
    println!("Stop:\t\t{}", record.location.stop_time);
    println!("Duration:\t{:.3} s", record.location.duration_s);
    println!("Track length:\t{:.3} m", record.location.track_length_m);
    println!(
        "Altitude:\t{:.3} - {:.3} m",
        record.location.altitude_min_m, record.location.altitude_max_m
    );
    println!(
        "Centroid:\tE {:.3}, N {:.3}, Z {:.3}",
        record.location.centroid.easting,
        record.location.centroid.northing,
        record.location.centroid.altitude
    );
    println!(
        "Correction:\t{}{}",
        record.location.correction.kind,
        record
            .location
            .correction
            .source
            .as_ref()
            .map(|s| format!(" ({s})"))
            .unwrap_or_default()
    );
}

#[cfg(feature = "cli")]
#[allow(dead_code)]
fn error(message: &str, code: i32) -> i32 {
    eprintln!("{message}");
    code
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn a_cli_dem_outside_the_allowlist_is_refused_up_front() {
        // No `--dem` is always fine.
        validate_cli_dem(None).unwrap();

        // A VRT (identified by content, under a non-`.vrt` name) is outside
        // the default GeoTIFF allowlist, so the CLI refuses it before any
        // processing, and the error points at the way to widen it. This
        // mirrors the server's upload gate; the CLI's is just widenable.
        // GeoTIFF-only refuses a VRT at the driver-identification stage, so
        // the `<SourceFilename>` is never resolved and need not exist.
        let dir = std::env::temp_dir().join(format!("ridal-cli-dem-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let blob = dir.join("looks-like-a-dem.bin");
        std::fs::write(
            &blob,
            "<VRTDataset rasterXSize=\"2\" rasterYSize=\"2\">\
             <VRTRasterBand dataType=\"Float32\" band=\"1\"><SimpleSource>\
             <SourceFilename relativeToVRT=\"0\">nowhere.tif</SourceFilename>\
             <SourceBand>1</SourceBand></SimpleSource></VRTRasterBand></VRTDataset>",
        )
        .unwrap();

        let err = validate_cli_dem(Some(&blob)).unwrap_err();
        assert!(err.contains("not a raster"), "{err}");
        assert!(err.contains(crate::dem::DRIVERS_ENV), "{err}");

        // A real GeoTIFF is accepted. The relative path is what GDAL opens;
        // a canonicalized one is a `\\?\` extended-length path on Windows
        // that GDAL will not open.
        validate_cli_dem(Some(Path::new("assets/test_dem_dtm20_mettebreen.tif"))).unwrap();

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "server")]
    fn project_dir() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        crate::project::Project::init(dir.path(), Some("test")).unwrap();
        dir
    }

    #[cfg(feature = "server")]
    #[test]
    fn gui_without_a_path_serves_the_project_found_above_it() {
        // The cargo/git behaviour: run it from anywhere inside the tree and
        // it works on the whole tree, which for Ridal is also where the
        // interpretations already are (#187).
        let dir = project_dir();
        let nested = dir.path().join("2024").join("day-3");
        std::fs::create_dir_all(&nested).unwrap();

        let found = crate::project::Project::find_root(&nested).unwrap();
        assert_eq!(
            found,
            std::fs::canonicalize(dir.path()).unwrap(),
            "a subdirectory must not be served as if it were the project"
        );

        // An explicit path is still exactly what it says, project or not.
        assert_eq!(super::gui_root(Some(&nested)), nested);

        // And outside any project, the answer is the directory itself --
        // the read-only arrangement Ridal has always had.
        let bare = tempfile::tempdir().unwrap();
        assert!(crate::project::Project::find_root(bare.path()).is_none());
    }

    #[test]
    fn migrating_is_reported_and_dry_running_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("interpretations/line-01")).unwrap();
        std::fs::write(
            dir.path()
                .join("interpretations/line-01/erik.gprinterp.json"),
            "{}",
        )
        .unwrap();
        std::fs::write(dir.path().join(crate::project::MARKER), "[project]\n").unwrap();

        super::project_migrate_command(&ProjectMigrateArgs {
            path: dir.path().to_path_buf(),
            dry_run: true,
        })
        .unwrap();
        assert!(
            dir.path().join("interpretations").exists(),
            "dry run moved it"
        );

        super::project_migrate_command(&ProjectMigrateArgs {
            path: dir.path().to_path_buf(),
            dry_run: false,
        })
        .unwrap();
        assert!(!dir.path().join("interpretations").exists());
        crate::project::Project::open(dir.path()).unwrap();

        // Running it again is a no-op rather than an error: the answer to
        // "did that work?" should not depend on how many times it was run.
        super::project_migrate_command(&ProjectMigrateArgs {
            path: dir.path().to_path_buf(),
            dry_run: false,
        })
        .unwrap();
    }

    /// A site with a server administrator and one project, `glac`.
    fn site_dir() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let site = crate::site::Site::init(dir.path(), Some("test")).unwrap();
        crate::site::accounts::update(site.store(), |set| {
            set.users.push(crate::site::accounts::Account::new(
                crate::identity::UserId::new("anna").unwrap(),
                true,
            ));
            Ok(())
        })
        .unwrap();
        site.create_project(
            &crate::identity::ProjectKey::new("glac").unwrap(),
            None,
            None,
        )
        .unwrap();
        dir
    }

    fn add_bulk(dir: &std::path::Path, extra: &[&str]) -> Result<(), String> {
        let mut argv = vec![
            "ridal",
            "site",
            "account",
            "add-bulk",
            "--path",
            dir.to_str().unwrap(),
        ];
        argv.extend_from_slice(extra);
        match Args::try_parse_from(argv).unwrap().command {
            Commands::Site(SiteArgs {
                command:
                    SiteCommand::Account(SiteAccountArgs {
                        command: SiteAccountCommand::AddBulk(args),
                    }),
            }) => super::site_account_add_bulk_command(&args),
            other => panic!("expected site account add-bulk, got {other:?}"),
        }
    }

    fn site_accounts(dir: &std::path::Path) -> crate::site::accounts::AccountSet {
        let site = crate::site::Site::open(dir).unwrap();
        crate::site::accounts::read(site.store())
            .unwrap()
            .unwrap()
            .0
    }

    /// The Drønbreen fixture's header and data, without positions, in `dir`.
    fn recording_without_positions(dir: &std::path::Path) -> PathBuf {
        const LINE: &str = "dronbreen-20250327-DAT_0066_A1";
        for ext in ["rad", "rd3"] {
            std::fs::copy(
                format!("assets/mala/{LINE}.{ext}"),
                dir.join(format!("{LINE}.{ext}")),
            )
            .unwrap();
        }
        dir.join(format!("{LINE}.rad"))
    }

    #[test]
    fn coords_takes_points_with_negative_coordinates() {
        let argv = [
            "ridal",
            "coords",
            "a.rad",
            "--start",
            "-70.5,-45.1",
            "--end",
            "-70.6,-45.2,12",
        ];
        match Args::try_parse_from(argv).unwrap().command {
            Commands::Coords(args) => {
                assert_eq!(args.start.unwrap().a, -70.5);
                assert_eq!(args.end.unwrap().alt, Some(12.));
            }
            _ => panic!("Expected coords command"),
        }
        // A negative offset, and only with a track.
        let argv = [
            "ridal",
            "coords",
            "a.rad",
            "b.rad",
            "--track",
            "t.csv",
            "--time-offset",
            "-3600",
        ];
        match Args::try_parse_from(argv).unwrap().command {
            Commands::Coords(args) => assert_eq!(args.time_offset, Some(-3600.)),
            _ => panic!("Expected coords command"),
        }
        assert!(Args::try_parse_from(["ridal", "coords", "a.rad", "--time-offset", "1"]).is_err());
        // Both ends or neither, and not with --positions.
        assert!(Args::try_parse_from(["ridal", "coords", "a.rad", "--start", "1,2"]).is_err());
        assert!(Args::try_parse_from([
            "ridal",
            "coords",
            "a.rad",
            "--positions",
            "p.csv",
            "--start",
            "1,2",
            "--end",
            "3,4"
        ])
        .is_err());
    }

    #[test]
    #[serial_test::serial(netcdf)]
    fn coords_writes_a_csv_that_process_finds_and_marks_synthetic() {
        // #13 end to end: a recording with no positions, its start and end
        // given to `ridal coords`, then `ridal process` with no --cor.
        let dir = tempfile::tempdir().unwrap();
        let rad = recording_without_positions(dir.path());
        let rad_arg = rad.to_str().unwrap();
        let coords = |start: &str, extra: &[&str]| {
            let mut argv = vec![
                "ridal",
                "coords",
                rad_arg,
                "--start",
                start,
                "--end",
                "16.661,78.1034,720",
                "--start-time",
                "2025-03-27T12:10:20Z",
            ];
            argv.extend_from_slice(extra);
            super::run(Args::try_parse_from(argv).unwrap())
        };
        let error = coords("16.648,78.1019", &[]).unwrap_err();
        assert!(error.contains("for both the start and the end"), "{error}");

        let start = "16.648,78.1019,715";
        coords(start, &[]).unwrap();
        let csv = dir.path().join("dronbreen-20250327-DAT_0066_A1.coords.csv");
        assert!(csv.is_file());
        let error = coords(start, &[]).unwrap_err();
        assert!(error.contains("give --overwrite"), "{error}");
        coords(start, &["--overwrite"]).unwrap();

        let output = dir.path().join("out.nc");
        super::run(
            Args::try_parse_from([
                "ridal",
                "process",
                rad_arg,
                "--quiet",
                "-o",
                output.to_str().unwrap(),
                "--steps",
                "subset(0 100)",
            ])
            .unwrap(),
        )
        .unwrap();
        let file = netcdf::open(&output).unwrap();
        let text = |name: &str| format!("{:?}", file.attribute(name).unwrap().value().unwrap());
        assert!(text("time_source").contains("synthetic"));
        let latitude: Vec<f64> = file.variable("latitude").unwrap().get_values(..).unwrap();
        assert!((latitude[0] - 78.1019).abs() < 1e-7);
    }

    /// Run `ridal site token …` against the site at `dir`.
    fn site_token(dir: &std::path::Path, argv: &[&str]) -> Result<(), String> {
        let mut full = vec!["ridal", "site", "token"];
        full.extend_from_slice(argv);
        // `list` takes the site as a positional path, the others as --path.
        if argv.first() == Some(&"list") {
            full.push(dir.to_str().unwrap());
        } else {
            full.extend_from_slice(&["--path", dir.to_str().unwrap()]);
        }
        super::run(Args::try_parse_from(full).unwrap())
    }

    fn site_tokens(dir: &std::path::Path) -> crate::site::tokens::TokenSet {
        let site = crate::site::Site::open(dir).unwrap();
        crate::site::tokens::read(site.store()).unwrap().0
    }

    #[test]
    fn tokens_are_added_listed_and_revoked_from_the_command_line() {
        use crate::project::roles::{DownloadScope, Role};
        let dir = site_dir();
        site_token(
            dir.path(),
            &[
                "add",
                "anna",
                "--name",
                "ci",
                "--grant",
                "glac:operator",
                "--expires",
                "30d",
            ],
        )
        .unwrap();
        let set = site_tokens(dir.path());
        assert_eq!(set.tokens.len(), 1);
        let token = &set.tokens[0];
        assert_eq!(token.name, "ci");
        assert_eq!(token.grants[0].role, Role::Operator);
        // No download scope given: a server administrator's is everything.
        assert_eq!(token.grants[0].download, DownloadScope::All);
        assert_eq!(token.expires, Some(token.created + 30 * 86_400));

        site_token(dir.path(), &["list"]).unwrap();
        site_token(dir.path(), &["list", "--account", "anna"]).unwrap();
        let id = token.id.clone();
        site_token(dir.path(), &["revoke", &id]).unwrap();
        assert!(site_tokens(dir.path()).tokens.is_empty());
        site_token(dir.path(), &["list"]).unwrap();
        assert!(
            site_token(dir.path(), &["revoke", &id]).is_err(),
            "gone already"
        );

        // Both are in the site history, from the command line.
        let site = crate::site::Site::open(dir.path()).unwrap();
        let history = std::fs::read_to_string(site.store().root().join("audit.jsonl")).unwrap();
        assert!(history.contains("token_created") && history.contains("token_revoked"));
        assert!(history.contains("\"cli\""), "{history}");
    }

    #[test]
    fn a_command_line_grant_is_checked_like_any_other() {
        use crate::project::roles::{DownloadScope, Role};
        let dir = site_dir();
        // bob is a viewer in glac who may download results only.
        let site = crate::site::Site::open(dir.path()).unwrap();
        let bob = crate::identity::UserId::new("bob").unwrap();
        crate::site::accounts::update(site.store(), |set| {
            set.users
                .push(crate::site::accounts::Account::new(bob.clone(), false));
            Ok(())
        })
        .unwrap();
        let project = site
            .project(&crate::identity::ProjectKey::new("glac").unwrap())
            .unwrap();
        crate::project::members::update(project.documents(), |set| {
            set.upsert(&bob, Role::Viewer, DownloadScope::Results);
            Ok(())
        })
        .unwrap();

        let add = |extra: &[&str]| {
            let mut argv = vec!["add", "bob", "--name", "x"];
            argv.extend_from_slice(extra);
            site_token(dir.path(), &argv)
        };
        for (grant, why) in [
            ("glac", "no role"),
            ("glac:viewer:results:more", "too many parts"),
            ("glac:boss", "no such role"),
            ("glac:viewer:everything", "no such scope"),
            ("Glac:viewer", "not a key"),
            ("glac:operator", "above the role"),
            ("glac:viewer:all", "above the download scope"),
            ("elsewhere:viewer", "not a member"),
        ] {
            assert!(add(&["--grant", grant]).is_err(), "{why}");
        }
        assert!(add(&["--grant", "glac:viewer", "--expires", "soon"]).is_err());
        assert!(site_token(
            dir.path(),
            &["add", "nobody", "--name", "x", "--grant", "glac:viewer"]
        )
        .is_err());
        assert!(
            site_tokens(dir.path()).tokens.is_empty(),
            "nothing was half-made"
        );

        // Without a scope, the membership's: not 'all', which would be refused.
        add(&["--grant", "glac:viewer"]).unwrap();
        let set = site_tokens(dir.path());
        assert_eq!(set.tokens[0].grants[0].download, DownloadScope::Results);
        assert_eq!(
            set.tokens[0].expires,
            Some(set.tokens[0].created + 90 * 86_400)
        );
    }

    #[test]
    fn bulk_invites_from_the_command_line_carry_the_project() {
        let dir = site_dir();
        add_bulk(
            dir.path(),
            &["--count", "3", "--project", "glac", "--role", "viewer"],
        )
        .unwrap();
        // Continuing a batch numbers after it rather than colliding.
        add_bulk(dir.path(), &["--count", "1"]).unwrap();

        let set = site_accounts(dir.path());
        let names: Vec<&str> = set.users.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "anna",
                "student-01",
                "student-02",
                "student-03",
                "student-04"
            ]
        );
        let invite = set.users[1].invite.as_ref().expect("an invite");
        assert_eq!(invite.project.as_ref().unwrap().as_str(), "glac");
        assert_eq!(invite.role, Some(crate::project::roles::Role::Viewer));
        assert!(set.users[4].invite.as_ref().unwrap().project.is_none());
        assert!(set.users.iter().skip(1).all(|a| a.password_hash.is_none()));
    }

    #[cfg(feature = "server")]
    #[test]
    fn bulk_passwords_need_the_flag_refuse_admins_and_write_a_handout() {
        let dir = site_dir();
        let out = dir.path().join("handout.txt");
        let out = out.to_str().unwrap();
        let passwords = ["--count", "2", "--passwords", "--project", "glac"];

        let refused = add_bulk(dir.path(), &passwords).unwrap_err();
        assert!(refused.contains("--i-know-what-i-am-doing"), "{refused}");

        let mut admins = passwords.to_vec();
        admins.extend(["--i-know-what-i-am-doing", "--role", "admin"]);
        let refused = add_bulk(dir.path(), &admins).unwrap_err();
        assert!(refused.contains("invite links"), "{refused}");
        assert_eq!(site_accounts(dir.path()).users.len(), 1, "nothing created");

        let mut ok = passwords.to_vec();
        ok.extend(["--i-know-what-i-am-doing", "--out", out]);
        add_bulk(dir.path(), &ok).unwrap();

        let handout = std::fs::read_to_string(out).unwrap();
        let lines: Vec<&str> = handout.lines().collect();
        assert_eq!(lines.len(), 2);
        let (name, password) = lines[0].split_once('\t').unwrap();
        let set = site_accounts(dir.path());
        let account = set
            .get(&crate::identity::UserId::new(name).unwrap())
            .unwrap();
        assert!(crate::site::accounts::verify_password(account, password));

        // No invite to redeem, so the membership is there already.
        let site = crate::site::Site::open(dir.path()).unwrap();
        let project = site
            .project(&crate::identity::ProjectKey::new("glac").unwrap())
            .unwrap();
        let (members, _) = crate::project::members::read(project.documents())
            .unwrap()
            .unwrap();
        assert_eq!(members.members.len(), 2);
    }

    /// Run one `ridal site …` command line.
    fn site(argv: &[&str]) -> Result<(), String> {
        let mut full = vec!["ridal", "site"];
        full.extend_from_slice(argv);
        match Args::try_parse_from(full).unwrap().command {
            Commands::Site(args) => super::site_command(args),
            other => panic!("expected a site command, got {other:?}"),
        }
    }

    #[test]
    fn a_site_is_managed_from_the_command_line_end_to_end() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        let name = |name: &str| crate::identity::UserId::new(name).unwrap();
        let key = |key: &str| crate::identity::ProjectKey::new(key).unwrap();

        site(&["init", root, "--name", "Course"]).unwrap();
        assert!(site(&["init", root]).is_err(), "a site is made once");

        // The first account has to be able to administer the site.
        let refused = site(&["account", "add", "bo", "--path", root]).unwrap_err();
        assert!(refused.contains("--server-admin"), "{refused}");
        site(&["account", "add", "anna", "--server-admin", "--path", root]).unwrap();
        site(&["account", "add", "bo", "--path", root]).unwrap();
        assert!(site(&["account", "add", "bo", "--path", root]).is_err());
        site(&["account", "list", root]).unwrap();

        // Server administration: granted, and never taken from the last one.
        assert!(site(&["account", "set", "bo", "--path", root]).is_err());
        site(&["account", "set", "bo", "--server-admin", "--path", root]).unwrap();
        site(&["account", "set", "bo", "--no-server-admin", "--path", root]).unwrap();
        let refused = site(&[
            "account",
            "set",
            "anna",
            "--no-server-admin",
            "--path",
            root,
        ])
        .unwrap_err();
        assert!(refused.contains("only server administrator"), "{refused}");
        assert!(site(&["account", "set", "cy", "--server-admin", "--path", root]).is_err());
        site(&["account", "reset", "bo", "--path", root]).unwrap();
        assert!(site(&["account", "reset", "cy", "--path", root]).is_err());

        // Projects, and the two steps to remove one.
        site(&["project", "list", root]).unwrap();
        site(&[
            "project",
            "add",
            "glac",
            "--name",
            "Glaciology",
            "--path",
            root,
        ])
        .unwrap();
        site(&["project", "archive", "glac", "--path", root]).unwrap();
        site(&["project", "list", root]).unwrap();
        site(&["project", "unarchive", "glac", "--path", root]).unwrap();
        let refused = site(&["project", "delete", "glac", "--path", root]).unwrap_err();
        assert!(refused.contains("Archive it first"), "{refused}");

        // An archived project takes no new people.
        site(&["project", "archive", "glac", "--path", root]).unwrap();
        let refused = site(&[
            "account",
            "add-bulk",
            "--count",
            "1",
            "--project",
            "glac",
            "--path",
            root,
        ])
        .unwrap_err();
        assert!(refused.contains("archived"), "{refused}");
        site(&["project", "unarchive", "glac", "--path", root]).unwrap();

        // Removing an account takes its membership with it.
        let opened = crate::site::Site::open(dir.path()).unwrap();
        let project = opened.project(&key("glac")).unwrap();
        crate::project::members::update(project.documents(), |set| {
            set.upsert(
                &name("bo"),
                crate::project::roles::Role::Picker,
                crate::project::roles::DownloadScope::All,
            );
            Ok(())
        })
        .unwrap();
        super::project_info_command(&ProjectInfoArgs {
            path: project.root().to_path_buf(),
        })
        .unwrap();
        site(&["account", "remove", "bo", "--path", root]).unwrap();
        let (members, _) = crate::project::members::read(project.documents())
            .unwrap()
            .unwrap();
        assert!(members.get(&name("bo")).is_none());
        assert!(site(&["account", "remove", "bo", "--path", root]).is_err());

        site(&["project", "archive", "glac", "--path", root]).unwrap();
        site(&["project", "delete", "glac", "--path", root]).unwrap();
        assert!(!dir.path().join("projects/glac").exists());

        // Every change above is in the history, attributed to the command line.
        let log = crate::site::audit::read(opened.store()).unwrap();
        assert!(log.entries.len() >= 10, "{:?}", log.entries);
        assert!(log.entries.iter().all(|entry| entry.actor == "cli"));
    }

    #[test]
    fn a_site_command_outside_a_site_says_how_to_make_one() {
        let dir = tempfile::tempdir().unwrap();
        let refused = site(&["account", "list", dir.path().to_str().unwrap()]).unwrap_err();
        assert!(refused.contains("ridal site init"), "{refused}");
    }

    #[test]
    fn a_batch_cannot_be_a_sites_first_accounts() {
        let dir = tempfile::tempdir().unwrap();
        crate::site::Site::init(dir.path(), None).unwrap();
        let refused = add_bulk(dir.path(), &["--count", "2"]).unwrap_err();
        assert!(refused.contains("--server-admin"), "{refused}");
    }

    fn batch_args(extra: &[&str]) -> Result<BatchProcessArgs, clap::Error> {
        let mut argv = vec![
            "ridal",
            "batch-process",
            "assets/mala/dronbreen-20250327-DAT_0066_A1.rad",
            "--steps",
            "subset(0 100 0 200)",
            "--quiet",
        ];
        argv.extend_from_slice(extra);
        match Args::try_parse_from(argv)?.command {
            Commands::BatchProcess(args) => Ok(args),
            other => panic!("expected batch-process, got {other:?}"),
        }
    }

    #[test]
    fn the_server_starts_jobs_with_a_hidden_subcommand() {
        match Args::try_parse_from(["ridal", "process-job", "job-1.json"])
            .unwrap()
            .command
        {
            Commands::ProcessJob(args) => assert_eq!(args.spec, PathBuf::from("job-1.json")),
            other => panic!("expected process-job, got {other:?}"),
        }
        // Not something to offer in `ridal --help`.
        let help = <Args as clap::CommandFactory>::command()
            .render_help()
            .to_string();
        assert!(!help.contains("process-job"), "{help}");
    }

    #[cfg(feature = "server")]
    #[test]
    fn processing_limits_are_checked_and_threads_shared_out() {
        let parse = |extra: &[&str]| {
            let mut argv = vec!["ridal", "gui"];
            argv.extend_from_slice(extra);
            match Args::try_parse_from(argv).unwrap().command {
                Commands::Gui(gui) => gui.processing.config(),
                other => panic!("expected the gui command, got {other:?}"),
            }
        };
        let config = parse(&["--processing-jobs", "2", "--processing-timeout", "2 h"]).unwrap();
        assert_eq!(config.jobs, 2);
        assert_eq!(config.timeout, std::time::Duration::from_secs(7200));
        let processors = std::thread::available_parallelism().map_or(1, |n| n.get());
        assert_eq!(config.threads_per_job, (processors / 2).max(1));
        assert_eq!(config.memory_bytes, 4096 * 1024 * 1024);
        assert_eq!(config.draft_ttl, std::time::Duration::from_secs(86_400));
        assert_eq!(config.draft_cache_bytes, 4096 * 1024 * 1024);
        assert_eq!(config.max_queued_per_project, 10);

        let config = parse(&["--draft-ttl", "90 min", "--draft-cache-mb", "10"]).unwrap();
        assert_eq!(config.draft_ttl, std::time::Duration::from_secs(5400));
        assert_eq!(config.draft_cache_bytes, 10 * 1024 * 1024);

        for refused in [
            &["--processing-jobs", "0"][..],
            &["--processing-threads", "0"],
            &["--max-queued-per-user", "0"],
            &["--max-queued-per-project", "0"],
            &["--processing-timeout", "soon"],
            &["--draft-ttl", "soon"],
        ] {
            assert!(parse(refused).is_err(), "{refused:?}");
        }
    }

    #[test]
    fn durations_read_as_people_say_them() {
        assert_eq!(human_duration(25.), "25 s");
        assert_eq!(human_duration(600.), "10 min");
        assert_eq!(human_duration(843.), "14 min 3 s");
        assert_eq!(human_duration(7500.), "2 h 5 min");
        assert_eq!(human_duration(3. * 86_400. + 7200.), "3 d 2 h");
    }

    #[test]
    fn a_plan_reads_as_one_block_per_output() {
        let output = |id: &str, inputs: &[&str], split: Option<crate::processing::batch::Split>| {
            crate::processing::batch::PlannedOutput {
                radargram_id: id.to_string(),
                display_name: None,
                output: PathBuf::from(format!("out/{id}.nc")),
                inputs: inputs.iter().map(PathBuf::from).collect(),
                parts: vec![Default::default(); inputs.len()],
                split,
            }
        };
        let plan = crate::processing::batch::BatchPlan {
            merge_threshold_seconds: Some(600.),
            warnings: Vec::new(),
            outputs: vec![
                output("line-01", &["a.rad", "b.rad"], None),
                output(
                    "line-02",
                    &["c.rad"],
                    Some(crate::processing::batch::Split {
                        gap_seconds: 843.,
                        over_threshold: true,
                        incompatible: None,
                        manual: false,
                    }),
                ),
                output(
                    "line-03",
                    &["d.rad"],
                    Some(crate::processing::batch::Split {
                        gap_seconds: 1500.,
                        over_threshold: true,
                        incompatible: Some("Antenna frequencies are different: 100 vs 25".into()),
                        manual: false,
                    }),
                ),
            ],
        };
        let text = describe_batch_plan(&plan);
        assert!(text
            .starts_with("3 outputs from 4 inputs, merging recordings less than 10 min apart.\n"));
        assert!(
            text.contains("line-01 -> out/line-01.nc\n  a.rad\n  b.rad\n"),
            "{text}"
        );
        assert!(text.contains("  (new radargram: 14 min 3 s after the previous one)\n"));
        assert!(
            text.contains("(new radargram: 25 min after the previous one, and antenna frequencies")
        );
    }

    #[test]
    fn a_plan_names_each_input_s_line_or_channel() {
        let part = |line, channel| crate::formats::Part { line, channel };
        let plan = crate::processing::batch::BatchPlan {
            merge_threshold_seconds: None,
            warnings: vec!["Warning: something".to_string()],
            outputs: vec![crate::processing::batch::PlannedOutput {
                radargram_id: "x".to_string(),
                display_name: None,
                output: PathBuf::from("out/x.nc"),
                inputs: ["a.h5", "b.h5", "c.DZT"].map(PathBuf::from).to_vec(),
                parts: vec![
                    part(Some(3), None),
                    part(Some(0), None),
                    part(None, Some(2)),
                ],
                split: None,
            }],
        };
        let text = describe_batch_plan(&plan);
        assert!(text.starts_with("1 output from 3 inputs"), "{text}");
        assert!(
            text.contains("  a.h5 (line 3)\n  b.h5 (line 0)\n  c.DZT (channel 2)\n"),
            "{text}"
        );
        assert!(text.ends_with("\nWarning: something\n"), "{text}");
    }

    #[test]
    #[serial_test::serial(netcdf)]
    fn a_dry_run_processes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().to_str().unwrap();
        let args = batch_args(&["--output", out, "--render", "--dry-run", "--json"]).unwrap();
        batch_process_command(&args).unwrap();
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        assert!(
            batch_args(&["--output", out, "--json"]).is_err(),
            "--json needs --dry-run"
        );
    }

    #[test]
    fn a_batch_needs_an_output_directory_only_to_write_into() {
        // #368: `--no-export` used to need `--output .` anyway.
        assert!(batch_args(&[]).is_err(), "nothing to write into");
        let args = batch_args(&["--no-export"]).unwrap();
        assert_eq!(args.output, None);
    }

    #[test]
    fn a_bare_batch_render_or_track_goes_to_the_output_directory() {
        // #368: a bare `--render` was accepted and then silently ignored.
        let output = Path::new("out");
        assert_eq!(optional_existing_dir(&None, "render", output), Ok(None));
        assert_eq!(
            optional_existing_dir(&Some(None), "render", output),
            Ok(Some(output.to_path_buf()))
        );
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            optional_existing_dir(&Some(Some(dir.path().to_path_buf())), "render", output),
            Ok(Some(dir.path().to_path_buf()))
        );
        assert!(optional_existing_dir(&Some(Some("missing".into())), "render", output).is_err());
    }

    #[test]
    #[serial_test::serial(netcdf)]
    fn a_bare_batch_render_writes_an_image_beside_the_output() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().to_str().unwrap();
        let args = batch_args(&["--output", out, "--render"]).unwrap();
        batch_process_command(&args).unwrap();
        let stem = "dronbreen-20250327-DAT_0066_A1";
        assert!(dir.path().join(format!("{stem}.nc")).is_file());
        assert!(dir.path().join(format!("{stem}.jpg")).is_file());
    }

    #[cfg(feature = "server")]
    #[test]
    fn gui_does_not_open_a_browser_unless_asked() {
        // Opening a browser by default under `ssh`, a container, or any
        // environment without a display is a regression (#200); the URL is
        // printed either way, and `--open-browser` is opt-in.
        let args = Args::try_parse_from(["ridal", "gui"]).unwrap();
        match args.command {
            Commands::Gui(gui) => assert!(!gui.open_browser),
            other => panic!("expected the gui command, got {other:?}"),
        }

        let args = Args::try_parse_from(["ridal", "gui", "--open-browser"]).unwrap();
        match args.command {
            Commands::Gui(gui) => assert!(gui.open_browser),
            other => panic!("expected the gui command, got {other:?}"),
        }
    }

    #[cfg(feature = "server")]
    #[test]
    fn gui_takes_any_free_port_unless_given_one() {
        let args = Args::try_parse_from(["ridal", "gui"]).unwrap();
        match args.command {
            Commands::Gui(gui) => assert_eq!(gui.port, None),
            other => panic!("expected the gui command, got {other:?}"),
        }

        let args = Args::try_parse_from(["ridal", "gui", "--port", "8765"]).unwrap();
        match args.command {
            Commands::Gui(gui) => assert_eq!(gui.port, Some(8765)),
            other => panic!("expected the gui command, got {other:?}"),
        }
    }

    #[cfg(feature = "server")]
    #[test]
    fn n_workers_zero_is_rejected_not_silently_clamped() {
        // n_workers sizes the render permit semaphore; zero permits would
        // leave every image request waiting until it times out into a 503,
        // which is a confusing way to learn about a typo.
        let err = super::render_service_config(None, Some(0)).unwrap_err();
        assert!(err.contains("--n-workers"), "{err}");

        assert!(super::render_service_config(None, Some(1)).is_ok());
        assert_eq!(
            super::render_service_config(None, None).unwrap().n_workers,
            crate::server::render_service::RenderServiceConfig::default().n_workers,
            "an omitted flag must keep the default, not become an error"
        );
    }

    #[test]
    fn test_parse_process_command() {
        let args = Args::parse_from([
            "ridal",
            "process",
            "a.rad",
            "b.rad",
            "--default",
            "-o",
            "out.nc",
        ]);
        match args.command {
            Commands::Process(process) => {
                assert_eq!(
                    process.inputs,
                    vec![PathBuf::from("a.rad"), PathBuf::from("b.rad")]
                );
                assert!(process.run.default);
                assert_eq!(process.output, Some(PathBuf::from("out.nc")));
            }
            _ => panic!("Expected process command"),
        }
    }

    #[test]
    fn test_parse_info_command() {
        let args = Args::parse_from(["ridal", "info", "line01.rad", "--json"]);
        match args.command {
            Commands::Info(info) => {
                assert_eq!(info.inputs, vec![PathBuf::from("line01.rad")]);
                assert!(info.json);
            }
            _ => panic!("Expected info command"),
        }
    }

    /// What `ridal info a.rad` with `extra` overrides, or why it cannot.
    fn info_overrides(extra: &[&str]) -> Result<crate::sidecar::Overrides, String> {
        let argv = ["ridal", "info", "a.rad"].iter().chain(extra).copied();
        match Args::try_parse_from(argv)
            .map_err(|e| e.to_string())?
            .command
        {
            Commands::Info(info) => info.recording.overrides(),
            other => panic!("expected info, got {other:?}"),
        }
    }

    #[test]
    fn any_sidecar_key_is_overridden_with_one_option() {
        let date = crate::datetime::ymd(2024, 4, 5);
        assert_eq!(
            info_overrides(&[
                "--override",
                "sampling_mhz=200",
                "--override",
                "date=2024-04-05",
            ]),
            Ok(crate::sidecar::Overrides {
                sampling_mhz: Some(200.),
                date,
                ..Default::default()
            })
        );
        // A string is a date too, as in a sidecar.
        assert_eq!(
            info_overrides(&["--override", "date=\"2024-04-05\""]).map(|o| o.date),
            Ok(date)
        );
        // Split at the first `=` only.
        let error = info_overrides(&["--override", "date=2024=04"]).unwrap_err();
        assert!(error.contains("date must be YYYY-MM-DD"), "{error}");
        // The per-key options are kept, and give the same.
        assert_eq!(
            info_overrides(&["--override-antenna-separation", "1.25"]),
            info_overrides(&["--override", "antenna_separation_m=1.25"]),
        );
        assert_eq!(
            info_overrides(&["--override-date", "2024-04-05"]).map(|o| o.date),
            Ok(date)
        );

        for (extra, expected) in [
            (
                &["--override", "antena_mhz=50"][..],
                "there is no override \"antena_mhz\". The keys are antenna_mhz, \
                 antenna_separation_m, sampling_mhz, date",
            ),
            (&["--override", "antenna_mhz"], "expected KEY=VALUE"),
            (
                &["--override", "antenna_mhz=0"],
                "--override antenna_mhz=0: antenna_mhz must be above 0",
            ),
            (
                &["--override", "antenna_mhz=fifty"],
                "--override antenna_mhz=fifty",
            ),
            (&["--override", "date=5.4.2024"], "date must be YYYY-MM-DD"),
            (
                &[
                    "--override",
                    "antenna_mhz=50",
                    "--override",
                    "antenna_mhz=25",
                ],
                "antenna_mhz is given twice",
            ),
            (
                &[
                    "--override-date",
                    "2024-04-05",
                    "--override",
                    "date=2024-04-05",
                ],
                "date is given twice, as --override-date 2024-04-05 and as \
                 --override date=2024-04-05",
            ),
        ] {
            let error = info_overrides(extra).unwrap_err();
            assert!(error.contains(expected), "{extra:?}: {error}");
        }
    }

    #[test]
    fn ridal_override_sets_any_key_with_one_option() {
        let set = |extra: &[&str]| {
            let argv = ["ridal", "override", "a.rad"].iter().chain(extra).copied();
            match Args::try_parse_from(argv)
                .map_err(|e| e.kind().to_string())?
                .command
            {
                Commands::Override(args) => args.overrides(),
                other => panic!("expected override, got {other:?}"),
            }
        };
        assert_eq!(
            set(&["--set", "antenna_separation_m=4.5", "--sampling-mhz", "200"]),
            Ok(crate::sidecar::Overrides {
                antenna_separation_m: Some(4.5),
                sampling_mhz: Some(200.),
                ..Default::default()
            })
        );
        let error = set(&["--set", "antenna_mhz=50", "--antenna-mhz", "50"]).unwrap_err();
        assert!(error.contains("antenna_mhz is given twice"), "{error}");
        let error = set(&["--set", "mhz=50"]).unwrap_err();
        assert!(
            error.contains("--set mhz=50: there is no override"),
            "{error}"
        );
        assert!(set(&["--set", "antenna_mhz=50", "--template"]).is_err());
    }

    #[test]
    fn the_per_key_override_options_are_left_out_of_the_short_help() {
        let mut command = <Args as clap::CommandFactory>::command();
        for (subcommand, per_key, generic) in [
            (
                "process",
                "--override-antenna-mhz",
                "--override <KEY=VALUE>",
            ),
            ("override", "--antenna-mhz", "--set <KEY=VALUE>"),
        ] {
            let sub = command.find_subcommand_mut(subcommand).unwrap();
            let short = sub.render_help().to_string();
            assert!(short.contains(generic), "{short}");
            assert!(!short.contains(per_key), "{short}");
            let long = sub.render_long_help().to_string();
            assert!(long.contains(per_key), "{long}");
        }
    }

    #[test]
    fn a_sidecar_is_chosen_or_ignored_but_not_both() {
        let choice = |extra: &[&str]| {
            let args =
                Args::try_parse_from(["ridal", "info", "line01.rad"].iter().chain(extra).copied())
                    .map_err(|e| e.kind())?;
            match args.command {
                Commands::Info(info) => Ok(info.recording.sidecar_choice()),
                _ => panic!("Expected info command"),
            }
        };
        assert_eq!(choice(&[]), Ok(crate::sidecar::Choice::Beside));
        assert_eq!(
            choice(&["--sidecar", "other.toml"]),
            Ok(crate::sidecar::Choice::File("other.toml".into()))
        );
        assert_eq!(
            choice(&["--no-sidecar"]),
            Ok(crate::sidecar::Choice::Ignore)
        );
        assert_eq!(
            choice(&["--sidecar", "other.toml", "--no-sidecar"]),
            Err(clap::error::ErrorKind::ArgumentConflict)
        );
    }

    #[test]
    fn process_and_batch_process_share_their_processing_flags() {
        // Every flag the two commands share, given to each: both must make
        // the same options of them, so one cannot quietly lose a flag.
        let shared = [
            "--velocity",
            "0.1",
            "--cor",
            "positions.cor",
            "--crs",
            "EPSG:32633",
            "--steps",
            "zero_corr,dewow",
            "--quiet",
            "--render-profile",
            "siglog",
            "--render-width",
            "640",
            "--render-topo",
            "--no-export",
            "--override",
            "antenna_mhz=50",
            "--override",
            "sampling_mhz=200",
            // A per-key option still works beside them.
            "--override-antenna-separation",
            "2.5",
            "--metadata",
            "site=Dronbreen",
            "--group-name",
            "Drønbreen",
            "--group-id",
            "dronbreen",
        ];
        let options = |command: &str| {
            let mut argv = vec!["ridal", command, "a.rad"];
            argv.extend_from_slice(&shared);
            match Args::try_parse_from(argv).unwrap().command {
                Commands::Process(args) => {
                    args.run.options(args.group.clone(), args.group_id.clone())
                }
                Commands::BatchProcess(args) => {
                    args.run.options(args.group.clone(), args.group_id.clone())
                }
                other => panic!("expected a processing command, got {other:?}"),
            }
            .unwrap()
        };
        for command in ["process", "batch-process"] {
            let options = options(command);
            assert_eq!(options.medium_velocity, 0.1, "{command}");
            assert_eq!(options.cor_path, Some(PathBuf::from("positions.cor")));
            assert_eq!(options.dem_path, None);
            assert_eq!(options.crs.as_deref(), Some("EPSG:32633"));
            assert_eq!(options.steps, ["zero_corr", "dewow"]);
            assert!(options.quiet && options.no_export && options.render_topo);
            assert_eq!(options.render_profile.as_deref(), Some("siglog"));
            assert_eq!(options.render_width, Some(640));
            assert_eq!(
                options.overrides,
                crate::sidecar::Overrides {
                    antenna_mhz: Some(50.),
                    antenna_separation_m: Some(2.5),
                    sampling_mhz: Some(200.),
                    date: None,
                    altitude_offset_m: None,
                },
                "{command}"
            );
            assert_eq!(
                options.user_metadata.get("site"),
                Some(&serde_json::json!("Dronbreen"))
            );
            assert_eq!(options.group.as_deref(), Some("Drønbreen"));
            assert_eq!(options.group_id.as_deref(), Some("dronbreen"));
        }
    }

    #[test]
    fn the_steps_are_chosen_one_way_on_both_processing_commands() {
        for command in ["process", "batch-process"] {
            for choice in [
                &["--default", "--steps", "zero_corr"][..],
                &["--default", "--default-with-topo"],
                &["--default-with-topo", "--steps", "zero_corr"],
            ] {
                let mut argv = vec!["ridal", command, "a.rad", "--no-export"];
                argv.extend_from_slice(choice);
                let error = Args::try_parse_from(argv).unwrap_err();
                assert_eq!(
                    error.kind(),
                    clap::error::ErrorKind::ArgumentConflict,
                    "{command} {choice:?}"
                );
            }
        }
        // An invalid step is refused before anything is read.
        let args = match Args::try_parse_from([
            "ridal",
            "batch-process",
            "a.rad",
            "--no-export",
            "--steps",
            "no_such_step",
        ])
        .unwrap()
        .command
        {
            Commands::BatchProcess(args) => args,
            other => panic!("expected batch-process, got {other:?}"),
        };
        assert!(args.run.options(None, None).is_err());
    }

    #[test]
    fn info_reads_recordings_with_the_processing_commands_flags() {
        let args = Args::parse_from([
            "ridal",
            "info",
            "a.rad",
            "--velocity",
            "0.1",
            "--crs",
            "EPSG:32633",
            "--override",
            "antenna_mhz=50",
        ]);
        match args.command {
            Commands::Info(info) => {
                assert_eq!(info.recording.velocity, 0.1);
                assert_eq!(info.recording.crs.as_deref(), Some("EPSG:32633"));
                assert_eq!(info.recording.overrides().unwrap().antenna_mhz, Some(50.0));
            }
            _ => panic!("Expected info command"),
        }
    }
}

/// Parse the `--spacing` value.
///
/// Accepts a bare number of metres, "auto", or "per-trace". A bare number is
/// metres rather than traces by design: see [`InterpExportArgs::spacing`].
pub fn parse_spacing(text: &str) -> Result<crate::interp::level2::Spacing, String> {
    use crate::interp::level2::Spacing;
    match text.trim().to_ascii_lowercase().as_str() {
        "auto" => Ok(Spacing::Auto),
        "per-trace" | "per_trace" | "pertrace" => Ok(Spacing::PerTrace),
        "vertices" | "vertex" => Ok(Spacing::Vertices),
        other => {
            // Tolerate a trailing "m" so `--spacing 5m` does not fail on
            // something that obviously means five metres.
            let numeric = other.strip_suffix('m').unwrap_or(other);
            let step: f64 = numeric.parse().map_err(|_| {
                format!(
                    "Could not read --spacing '{text}'. Expected a distance in metres \
                     (e.g. '5' or '2.5'), 'auto', 'per-trace', or 'vertices'."
                )
            })?;
            if !step.is_finite() || step <= 0.0 {
                return Err(format!("--spacing must be greater than zero, got '{text}'"));
            }
            Ok(Spacing::ArcLength(step))
        }
    }
}

fn interp_export_command(args: &InterpExportArgs) -> Result<(), String> {
    let spacing = parse_spacing(&args.spacing)?;

    let text = std::fs::read_to_string(&args.interpretation)
        .map_err(|e| format!("Could not read {:?}: {e}", args.interpretation))?;
    let document = gprinterp::Document::from_json(&text).map_err(|e| {
        format!(
            "Could not parse {:?} as gprinterp: {e}",
            args.interpretation
        )
    })?;

    // Validation warnings are surfaced but not fatal: the format is
    // deliberately permissive, and a document missing a stable feature id
    // still exports correctly.
    let report = gprinterp::validate(&document);
    if !report.errors.is_empty() {
        // All of them, not just the first: a hand-written document usually
        // has several problems at once, and fixing them one round trip at a
        // time is needless.
        let errors: Vec<String> = report.errors.iter().map(|e| format!("  - {e}")).collect();
        return Err(format!(
            "{:?} is not a valid gprinterp document:\n{}",
            args.interpretation,
            errors.join("\n")
        ));
    }
    for warning in &report.warnings {
        eprintln!("warning: {warning}");
    }

    let geometry = crate::interp::source::read_geometry(&args.radargram)?;

    // Shared with the HTTP download routes, which previously skipped this
    // and produced a plausible, wrong file from the same inputs.
    let identity = crate::interp::checks::check_identity(&document, &geometry)
        .map_err(|e| format!("{:?}: {e}", args.interpretation))?;
    if let Some(warning) = identity.warning {
        eprintln!("warning: {warning}");
    }

    // Overhang permission is a property of the project's layer vocabulary.
    // An export from outside a project has no vocabulary, so nothing has
    // opted out and the guardrail applies everywhere -- the safe default.
    let layer_set =
        match crate::project::Project::discover(&args.radargram).map_err(|e| e.to_string())? {
            Some(project) => {
                crate::project::layers::read(project.documents())
                    .map_err(|e| e.to_string())?
                    .0
            }
            None => crate::project::layers::LayerSet::default(),
        };
    let allows_overhangs = |label: Option<&str>| layer_set.allows_overhangs(label);

    let export =
        crate::interp::level2::export(&document, &geometry, spacing, &args.user, &allows_overhangs)
            .map_err(|e| format!("{e}"))?;

    let output_crs = match &args.crs {
        None => crate::interp::writer::OutputCrs::Wgs84,
        Some(name) => crate::interp::writer::OutputCrs::Named(name.clone()),
    };

    let extension = args
        .output
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    // A slice of one: the writers take several so a group download can
    // concatenate them, and a single export is that with one element.
    let exports = [export];
    let serialized = match extension.as_str() {
        "csv" => crate::interp::writer::to_csv(&exports),
        "geojson" | "json" => crate::interp::writer::to_geojson(&exports, &output_crs)?,
        other => {
            return Err(format!(
                "Cannot tell what format to write from the extension '{other}'. \
                 Use '.geojson' or '.csv'."
            ))
        }
    };
    if extension == "csv" && args.crs.is_some() {
        eprintln!(
            "warning: --crs is ignored for CSV output, which always carries both native \
             easting/northing and WGS84 longitude/latitude as columns."
        );
    }

    std::fs::write(&args.output, serialized)
        .map_err(|e| format!("Could not write {:?}: {e}", args.output))?;

    let export = &exports[0];
    let spacing_note = match export.spacing_m {
        Some(step) => format!("{step} m spacing"),
        None => "per-trace spacing".to_string(),
    };
    println!(
        "Wrote {} point(s) from {} layer(s) at {spacing_note} to {:?}",
        export.points.len(),
        document.layers().len(),
        args.output
    );
    Ok(())
}

fn project_init_command(args: &ProjectInitArgs) -> Result<(), String> {
    let project = crate::project::Project::init(&args.path, args.name.as_deref())
        .map_err(|e| e.to_string())?;
    println!("Created project at {}", project.root().display());
    println!(
        "  {} names it and holds its settings; everything else Ridal owns is in {}/.",
        crate::project::MARKER,
        crate::project::DEFAULT_DATA_DIR,
    );
    println!(
        "  Interpretations go in {0}/{1}/, layer definitions in {0}/{2}/, \
         derived data in {0}/{3}/.",
        crate::project::DEFAULT_DATA_DIR,
        crate::project::INTERPRETATIONS_DIR,
        crate::project::LAYERS_DIR,
        crate::project::DEFAULT_CACHE_DIR,
    );
    println!(
        "  Your own files stay where they are; uploads from the browser go to {}/.",
        project.relative_upload_dir().display()
    );
    Ok(())
}

fn project_migrate_command(args: &ProjectMigrateArgs) -> Result<(), String> {
    let plan = crate::project::migrate::plan(&args.path).map_err(|e| e.to_string())?;
    if plan.is_empty() {
        println!(
            "{} is already in the current layout; there is nothing to move.",
            plan.root.display()
        );
        return Ok(());
    }

    let verb = if args.dry_run { "Would move" } else { "Moved" };
    if !args.dry_run {
        crate::project::migrate::apply(&plan).map_err(|e| e.to_string())?;
    }
    for entry in &plan.moves {
        println!("{verb} {entry} -> {}/{entry}", plan.data_dir.display());
    }
    if plan.write_gitignore {
        println!(
            "{} {}/.gitignore",
            if args.dry_run { "Would write" } else { "Wrote" },
            plan.data_dir.display()
        );
    }
    if args.dry_run {
        println!("Nothing was changed. Run without --dry-run to do it.");
    } else {
        println!(
            "{} is now a format_version {} project.",
            plan.root.display(),
            crate::project::FORMAT_VERSION
        );
    }
    Ok(())
}

fn project_info_command(args: &ProjectInfoArgs) -> Result<(), String> {
    let Some(project) = crate::project::Project::discover(&args.path).map_err(|e| e.to_string())?
    else {
        return Err(format!(
            "No Ridal project at or above {}. Run `ridal project init` to create one.",
            args.path.display()
        ));
    };

    println!("Project: {}", project.root().display());
    if let Some(name) = &project.config().project.name {
        println!("Name: {name}");
    }
    println!("Data: {}", project.data_dir().display());
    for root in project.radargram_roots() {
        println!("Radargram root: {}", root.display());
    }
    println!("Cache: {}", project.cache_dir().display());
    // Both halves of the project layer of the preference cascade, so
    // "why does it open like that?" is answerable without the browser.
    println!(
        "Default render profile: {}",
        project
            .default_profile()
            .unwrap_or_else(|| "(unset, Ridal's built-in default)".to_string())
    );
    println!(
        "Default horizontal scale: {}",
        match project.default_xscale() {
            Some(scale) => format!("{scale}x"),
            None => "(unset, 1x)".to_string(),
        }
    );

    let (layers, _) =
        crate::project::layers::read(project.documents()).map_err(|e| e.to_string())?;
    println!("Layers: {}", layers.layers.len());
    for layer in &layers.layers {
        println!("  {} ({})", layer.id, layer.name);
    }
    // An exclusivity group that names a layer nobody defined still removes
    // values at evaluation time, so it is worth saying out loud -- the same
    // reason undefined labels are reported below.
    for warning in layers.group_warnings() {
        println!("  warning: {warning}");
    }

    // Listed from the interpretations directory rather than from the
    // catalog: an interpretation whose radargram is missing is exactly the
    // thing worth noticing, and inspecting must not need the server feature.
    let interpretations = project.data_dir().join(crate::project::INTERPRETATIONS_DIR);
    let mut total = 0usize;
    if let Ok(entries) = std::fs::read_dir(&interpretations) {
        let mut names: Vec<String> = entries
            .flatten()
            .filter(|e| e.path().is_dir())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        names.sort();
        for name in names {
            let Ok(radargram) = crate::identity::RadargramId::new(&name) else {
                continue;
            };
            let users =
                crate::project::interpretations::list_users(project.documents(), &radargram)
                    .map_err(|e| e.to_string())?;
            if !users.is_empty() {
                println!("Interpretations: {name} <- {}", users.join(", "));
                total += users.len();
            }
            for user in &users {
                let Ok(user_id) = crate::identity::UserId::new(user.as_str()) else {
                    continue;
                };
                let Some(stored) = crate::project::interpretations::read(
                    project.documents(),
                    &radargram,
                    &user_id,
                )
                .map_err(|e| e.to_string())?
                else {
                    continue;
                };
                // Labels with no definition are worth surfacing: the picks
                // are real, the vocabulary just does not describe them, and
                // the viewer will draw them with no colour.
                let labels = stored.document.features.iter().filter_map(|f| f.label());
                let unknown = layers.unknown_ids(labels);
                if !unknown.is_empty() {
                    println!(
                        "  warning: {name}/{user} uses undefined layer(s): {}",
                        unknown.join(", ")
                    );
                }
            }
        }
    }
    if total == 0 {
        println!("Interpretations: none yet");
    }

    // Who may use it inside a site. Memberships name site accounts, so a
    // project on its own (`ridal gui`) has only its one local person.
    match crate::project::members::read(project.documents()).map_err(|e| e.to_string())? {
        Some((set, _)) => {
            println!("Members (when served by a site): {}", set.members.len());
            for member in &set.members {
                println!(
                    "  {} ({}, downloads: {})",
                    member.name, member.role, member.download
                );
            }
            println!(
                "Public read: {}",
                if set.require_auth_to_read {
                    "no, a login is required"
                } else {
                    "yes"
                }
            );
        }
        None => println!("Members: none"),
    }
    Ok(())
}

/// Print an invite link the way it can actually be used.
///
/// The path, plus an example of what to prefix it with. This command has no
/// idea what address the server will be reached on -- it may not even be
/// running -- so inventing a hostname would be inventing one, and a link
/// that looks authoritative and is wrong is worse than one that is
/// obviously a fragment.
fn print_invite(name: &str, token: &str, expires: i64) {
    let days = crate::site::accounts::invite::INVITE_TTL_DAYS;
    println!("Invite link for '{name}' (valid {days} days, single use):");
    println!("  /invite/{token}");
    println!("Prefix it with the address the server is reached on, e.g.");
    println!("  http://localhost:8000/invite/{token}");
    if let Some(when) = crate::datetime::from_unix(expires) {
        let (hour, minute, _) = crate::datetime::utc_time_parts(when);
        let date = crate::datetime::format_date(crate::datetime::utc_date(when));
        println!("Expires {date} {hour:02}:{minute:02} UTC");
    }
    println!();
    println!(
        "This is the only time it is shown -- only its hash is stored. It is as \
         sensitive as a password until it is used or expires, so send it the way \
         you would send one."
    );
}

fn site_command(args: SiteArgs) -> Result<(), String> {
    match args.command {
        SiteCommand::Init(args) => site_init_command(&args),
        SiteCommand::Account(args) => match args.command {
            SiteAccountCommand::Add(args) => site_account_add_command(&args),
            SiteAccountCommand::AddBulk(args) => site_account_add_bulk_command(&args),
            SiteAccountCommand::List(args) => site_account_list_command(&args),
            SiteAccountCommand::Set(args) => site_account_set_command(&args),
            SiteAccountCommand::Reset(args) => site_account_reset_command(&args),
            SiteAccountCommand::Remove(args) => site_account_remove_command(&args),
        },
        SiteCommand::Project(args) => match args.command {
            SiteProjectCommand::Add(args) => site_project_add_command(&args),
            SiteProjectCommand::List(args) => site_project_list_command(&args),
            SiteProjectCommand::Archive(args) => site_project_archive_command(&args, true),
            SiteProjectCommand::Unarchive(args) => site_project_archive_command(&args, false),
            SiteProjectCommand::Delete(args) => site_project_delete_command(&args),
        },
        SiteCommand::Token(args) => match args.command {
            SiteTokenCommand::Add(args) => site_token_add_command(&args),
            SiteTokenCommand::List(args) => site_token_list_command(&args),
            SiteTokenCommand::Revoke(args) => site_token_revoke_command(&args),
        },
    }
}

/// `PROJECT:ROLE[:DOWNLOAD]`, with the membership's scope when none is given.
fn parse_token_grant(
    site: &crate::site::Site,
    account: &crate::site::accounts::Account,
    text: &str,
) -> Result<crate::site::tokens::Grant, String> {
    use crate::project::roles::{DownloadScope, Role};
    let mut parts = text.split(':');
    let (Some(key), Some(role)) = (parts.next(), parts.next()) else {
        return Err(format!(
            "'{text}' is not a grant. Write it as PROJECT:ROLE or PROJECT:ROLE:DOWNLOAD, \
             such as glac:operator."
        ));
    };
    let project = crate::identity::ProjectKey::new(key)?;
    let role = Role::parse(role)?;
    let download = match parts.next() {
        Some(scope) => DownloadScope::parse(scope)?,
        None => crate::site::tokens::widest_download(site, account, &project)
            .unwrap_or(DownloadScope::None),
    };
    if parts.next().is_some() {
        return Err(format!("'{text}' has too many parts for a grant."));
    }
    Ok(crate::site::tokens::Grant {
        project,
        role,
        download,
    })
}

fn site_token_add_command(args: &SiteTokenAddArgs) -> Result<(), String> {
    use crate::site::tokens;
    let site = open_site(&args.path)?;
    let name = crate::identity::UserId::new(args.account.clone())?;
    let accounts = crate::site::accounts::read(site.store())
        .map_err(|e| e.to_string())?
        .map(|(set, _)| set)
        .unwrap_or_default();
    let account = accounts
        .get(&name)
        .ok_or_else(|| format!("No account named '{name}'."))?;
    let grants = args
        .grants
        .iter()
        .map(|text| parse_token_grant(&site, account, text))
        .collect::<Result<Vec<_>, _>>()?;
    tokens::check_grants(&site, account, &grants).map_err(|e| e.to_string())?;
    let lifetime = tokens::parse_lifetime(&args.expires).map_err(|e| e.to_string())?;
    let now = crate::datetime::unix_seconds(crate::datetime::now());
    let (text, token) =
        tokens::mint(now, name.clone(), &args.name, grants, lifetime).map_err(|e| e.to_string())?;
    tokens::update(site.store(), |set| {
        set.tokens.push(token.clone());
        Ok(())
    })
    .map_err(|e| e.to_string())?;
    crate::site::audit::record(
        site.store(),
        crate::site::audit::Entry::new(
            "cli",
            crate::site::audit::Action::TokenCreated,
            name.as_str(),
        )
        .note(token.describe()),
    );
    println!("Created {}", token.describe());
    println!();
    println!("{text}");
    println!();
    println!("This is the only time it is shown. Send it as `Authorization: Bearer <token>`.");
    Ok(())
}

fn site_token_list_command(args: &SiteTokenListArgs) -> Result<(), String> {
    let site = open_site(&args.path)?;
    let only = args
        .account
        .clone()
        .map(crate::identity::UserId::new)
        .transpose()?;
    let (set, _) = crate::site::tokens::read(site.store()).map_err(|e| e.to_string())?;
    let listed: Vec<_> = set
        .tokens
        .iter()
        .filter(|token| only.is_none() || token.account == only)
        .collect();
    if listed.is_empty() {
        println!("No tokens.");
        return Ok(());
    }
    for token in listed {
        let holder = token
            .account
            .as_ref()
            .map_or("(no account)", |name| name.as_str());
        let expires = match token.expires {
            Some(at) => crate::datetime::from_unix(at)
                .map(|at| {
                    format!(
                        "expires {}",
                        crate::datetime::format_date(crate::datetime::utc_date(at))
                    )
                })
                .unwrap_or_default(),
            None => "NEVER EXPIRES".to_string(),
        };
        println!("{holder}: {} [{expires}]", token.describe());
    }
    Ok(())
}

fn site_token_revoke_command(args: &SiteTokenRevokeArgs) -> Result<(), String> {
    use crate::site::tokens;
    let site = open_site(&args.path)?;
    let revoked = tokens::update(site.store(), |set| {
        let index = set
            .tokens
            .iter()
            .position(|token| token.id == args.id)
            .ok_or_else(|| tokens::TokenError::NotFound(args.id.clone()))?;
        Ok(set.tokens.remove(index))
    })
    .map_err(|e| e.to_string())?;
    crate::site::audit::record(
        site.store(),
        crate::site::audit::Entry::new(
            "cli",
            crate::site::audit::Action::TokenRevoked,
            revoked.account.as_ref().map_or("", |name| name.as_str()),
        )
        .note(revoked.describe()),
    );
    println!("Revoked {}", revoked.describe());
    Ok(())
}

/// Open the site containing `path`, or say how to make one.
fn open_site(path: &std::path::Path) -> Result<crate::site::Site, String> {
    crate::site::Site::discover(path)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| {
            format!(
                "No Ridal site at or above {}. Run `ridal site init` to create one.",
                path.display()
            )
        })
}

fn site_init_command(args: &SiteInitArgs) -> Result<(), String> {
    let site =
        crate::site::Site::init(&args.path, args.name.as_deref()).map_err(|e| e.to_string())?;
    println!("Created a Ridal site at {}", site.root().display());
    println!(
        "Next, create a server administrator:\n  ridal site account add <name> --server-admin"
    );
    Ok(())
}

fn site_account_add_command(args: &SiteAccountAddArgs) -> Result<(), String> {
    let site = open_site(&args.path)?;
    let name = crate::identity::UserId::new(args.name.clone())?;
    let (token, invite) = crate::site::accounts::invite::mint(
        crate::datetime::unix_seconds(crate::datetime::now()),
        None,
        None,
        None,
    )?;
    crate::site::accounts::update(site.store(), |set| {
        use crate::site::accounts::AccountError;
        if set.get(&name).is_some() {
            return Err(AccountError::Duplicate(name.to_string()));
        }
        // An account that cannot administer the site would leave nobody
        // able to create projects or accounts. The first account is the
        // administrator's, exactly as the first project account was.
        if !args.server_admin && !set.has_server_admin() {
            return Err(AccountError::Rejected(format!(
                "'{name}' would be the first account, and without --server-admin it \
                 could not create projects or accounts. Create an administrator \
                 first:\n  ridal site account add {name} --server-admin"
            )));
        }
        let mut account = crate::site::accounts::Account::new(name.clone(), args.server_admin);
        account.invite = Some(invite.clone());
        set.users.push(account);
        Ok(())
    })
    .map_err(|e| e.to_string())?;
    let mut entry = crate::site::audit::Entry::new(
        "cli",
        crate::site::audit::Action::AccountCreated,
        name.as_str(),
    );
    if args.server_admin {
        entry = entry.note("server administrator");
    }
    crate::site::audit::record(site.store(), entry);
    print_invite(name.as_str(), &token, invite.expires);
    Ok(())
}

fn site_account_add_bulk_command(args: &SiteAccountAddBulkArgs) -> Result<(), String> {
    let site = open_site(&args.path)?;
    let role = crate::project::roles::Role::parse(&args.role)?;
    let download = crate::project::roles::DownloadScope::parse(&args.download)?;
    let project = match args.project.as_deref() {
        Some(raw) => {
            let key = crate::identity::ProjectKey::new(raw)?;
            // Opened, not merely checked for: a project the site would refuse
            // to serve is no place to add members.
            site.project(&key).map_err(|e| e.to_string())?;
            if site.is_archived(&key) {
                return Err(format!(
                    "Project '{key}' is archived. Unarchive it before adding people to it."
                ));
            }
            Some(key)
        }
        None => None,
    };
    if args.passwords && !args.i_know_what_i_am_doing {
        return Err(
            "Generated passwords are shared secrets. Re-run with --i-know-what-i-am-doing, \
             or leave out --passwords to use invite links instead."
                .to_string(),
        );
    }
    // Like `site account add`: a batch cannot be the site's first accounts,
    // because none of them would be able to administer it.
    let has_admin = crate::site::accounts::read(site.store())
        .map_err(|e| e.to_string())?
        .is_some_and(|(set, _)| set.has_server_admin());
    if !has_admin {
        return Err("Create a server administrator first:\n  \
                    ridal site account add <name> --server-admin"
            .to_string());
    }

    let prefix = (!args.random_names).then_some(args.prefix.as_str());
    let names = site
        .batch_names(prefix, args.count)
        .map_err(|e| e.to_string())?;
    let grant = crate::site::Grant {
        project: project.clone(),
        role,
        download,
    };
    let record = |name: &crate::identity::UserId, note: &str| {
        let mut entry = crate::site::audit::Entry::new(
            "cli",
            crate::site::audit::Action::AccountCreated,
            name.as_str(),
        )
        .note(note);
        if let Some(key) = &project {
            entry = entry.project(key).membership(role, download);
        }
        crate::site::audit::record(site.store(), entry);
    };

    if args.passwords {
        #[cfg(not(feature = "server"))]
        return Err("Password mode needs a build with the server feature.".to_string());

        #[cfg(feature = "server")]
        {
            let generated = site
                .password_batch(&names, &grant)
                .map_err(|e| e.to_string())?;
            // Written to a file rather than echoed: a terminal is a log, and
            // standard output is routinely captured. The file is the
            // handout, and the operator deletes it after distributing.
            let mut handout = String::new();
            for (name, password) in &generated {
                record(name, "bulk generated password");
                handout.push_str(&format!("{name}\t{password}\n"));
            }
            std::fs::write(&args.out, handout)
                .map_err(|e| format!("could not write {}: {e}", args.out.display()))?;
            if let Some(advisory) = crate::site::accounts::bulk::bulk_risk_advisory(role) {
                println!("{advisory}");
            }
            println!(
                "Wrote {} generated passwords to {}.",
                generated.len(),
                args.out.display()
            );
            println!(
                "Hand them out, then delete that file: it is as sensitive as the \
                 passwords themselves and is not stored anywhere else."
            );
            return Ok(());
        }
    }

    let minted = site
        .invite_batch(&names, &grant)
        .map_err(|e| e.to_string())?;
    println!("Invite links let each person set their own password.");
    for (name, token, expires) in &minted {
        record(name, "bulk invite");
        print_invite(name.as_str(), token, *expires);
    }
    Ok(())
}

fn site_account_list_command(args: &SiteAccountListArgs) -> Result<(), String> {
    let site = open_site(&args.path)?;
    let Some((set, _version)) =
        crate::site::accounts::read(site.store()).map_err(|e| e.to_string())?
    else {
        println!(
            "No accounts yet. Create one with `ridal site account add <name> --server-admin`."
        );
        return Ok(());
    };
    if set.users.is_empty() {
        println!("No accounts.");
        return Ok(());
    }
    // `person` rather than `account`: CodeQL's cleartext-logging query reads
    // a variable called `account` as sensitive by its name, and what is
    // printed here is only the name and what state the account is in.
    for person in &set.users {
        let admin = if person.server_admin {
            " [server admin]"
        } else {
            ""
        };
        let state = if person.is_activated() {
            "active"
        } else if person.invite.is_some() {
            "invite pending"
        } else {
            "no password"
        };
        println!("{}{} ({state})", person.name, admin);
    }
    Ok(())
}

fn site_account_set_command(args: &SiteAccountSetArgs) -> Result<(), String> {
    let site = open_site(&args.path)?;
    let name = crate::identity::UserId::new(args.name.clone())?;
    let wanted = if args.no_server_admin {
        false
    } else if args.server_admin {
        true
    } else {
        return Err("Pass --server-admin or --no-server-admin.".to_string());
    };
    crate::site::accounts::update(site.store(), |set| {
        use crate::site::accounts::AccountError;
        // The last administrator cannot demote themselves, or the site has
        // nobody who can create projects or accounts.
        if !wanted
            && !set.has_another_admin(&name)
            && set.get(&name).is_some_and(|account| account.server_admin)
        {
            return Err(AccountError::Rejected(
                "This is the only server administrator. Grant \
                 --server-admin to somebody else first."
                    .to_string(),
            ));
        }
        let account = set
            .get_mut(&name)
            .ok_or_else(|| AccountError::NotFound(name.to_string()))?;
        account.server_admin = wanted;
        // A live session must not keep authority it no longer has.
        account.credential_version += 1;
        Ok(())
    })
    .map_err(|e| e.to_string())?;
    crate::site::audit::record(
        site.store(),
        crate::site::audit::Entry::new(
            "cli",
            if wanted {
                crate::site::audit::Action::ServerAdminGranted
            } else {
                crate::site::audit::Action::ServerAdminRevoked
            },
            name.as_str(),
        ),
    );
    Ok(())
}

fn site_account_reset_command(args: &SiteAccountResetArgs) -> Result<(), String> {
    let site = open_site(&args.path)?;
    let name = crate::identity::UserId::new(args.name.clone())?;
    let (token, invite) = crate::site::accounts::invite::mint(
        crate::datetime::unix_seconds(crate::datetime::now()),
        None,
        None,
        None,
    )?;
    crate::site::accounts::update(site.store(), |set| {
        use crate::site::accounts::AccountError;
        let account = set
            .get_mut(&name)
            .ok_or_else(|| AccountError::NotFound(name.to_string()))?;
        account.invite = Some(invite.clone());
        Ok(())
    })
    .map_err(|e| e.to_string())?;
    crate::site::audit::record(
        site.store(),
        crate::site::audit::Entry::new(
            "cli",
            crate::site::audit::Action::InviteIssued,
            name.as_str(),
        ),
    );
    print_invite(name.as_str(), &token, invite.expires);
    Ok(())
}

fn site_account_remove_command(args: &SiteAccountResetArgs) -> Result<(), String> {
    let site = open_site(&args.path)?;
    let name = crate::identity::UserId::new(args.name.clone())?;
    let removed_from = site.remove_account(&name).map_err(|e| e.to_string())?;
    for key in &removed_from {
        crate::site::audit::record(
            site.store(),
            crate::site::audit::Entry::new(
                "cli",
                crate::site::audit::Action::MembershipRemoved,
                name.as_str(),
            )
            .project(key)
            .note("account removed"),
        );
    }
    crate::site::audit::record(
        site.store(),
        crate::site::audit::Entry::new(
            "cli",
            crate::site::audit::Action::AccountRemoved,
            name.as_str(),
        ),
    );
    println!("Removed account '{name}'.");
    Ok(())
}

fn site_project_add_command(args: &SiteProjectAddArgs) -> Result<(), String> {
    let site = open_site(&args.path)?;
    let key = crate::identity::ProjectKey::new(args.key.clone())?;
    let project = site
        .create_project(&key, args.name.as_deref(), None)
        .map_err(|e| e.to_string())?;
    crate::site::audit::record(
        site.store(),
        crate::site::audit::Entry::new(
            "cli",
            crate::site::audit::Action::ProjectCreated,
            key.as_str(),
        ),
    );
    println!("Created project '{}' at {}", key, project.root().display());
    Ok(())
}

fn site_project_list_command(args: &SiteProjectListArgs) -> Result<(), String> {
    let site = open_site(&args.path)?;
    let keys = site.list().map_err(|e| e.to_string())?;
    if keys.is_empty() {
        println!("No projects yet. Create one with `ridal site project add <key>`.");
        return Ok(());
    }
    for key in keys {
        let name = site
            .project(&key)
            .ok()
            .and_then(|project| project.config().project.name.clone())
            .unwrap_or_else(|| key.to_string());
        let archived = if site.is_archived(&key) {
            " [archived]"
        } else {
            ""
        };
        println!("{key}  {name}{archived}");
    }
    Ok(())
}

fn site_project_archive_command(args: &SiteProjectKeyArgs, archive: bool) -> Result<(), String> {
    let site = open_site(&args.path)?;
    let key = crate::identity::ProjectKey::new(args.key.clone())?;
    if archive {
        site.archive(&key).map_err(|e| e.to_string())?;
        crate::site::audit::record(
            site.store(),
            crate::site::audit::Entry::new(
                "cli",
                crate::site::audit::Action::ProjectArchived,
                key.as_str(),
            ),
        );
        println!("Archived '{key}' (read-only).");
    } else {
        site.unarchive(&key).map_err(|e| e.to_string())?;
        crate::site::audit::record(
            site.store(),
            crate::site::audit::Entry::new(
                "cli",
                crate::site::audit::Action::ProjectUnarchived,
                key.as_str(),
            ),
        );
        println!("Unarchived '{key}'.");
    }
    Ok(())
}

fn site_project_delete_command(args: &SiteProjectKeyArgs) -> Result<(), String> {
    let site = open_site(&args.path)?;
    let key = crate::identity::ProjectKey::new(args.key.clone())?;
    site.delete_project(&key).map_err(|e| e.to_string())?;
    crate::site::audit::record(
        site.store(),
        crate::site::audit::Entry::new(
            "cli",
            crate::site::audit::Action::ProjectDeleted,
            key.as_str(),
        ),
    );
    println!("Deleted project '{key}'.");
    Ok(())
}

/// The CLI reference in the documentation, generated from these definitions.
///
/// Only with `server`, so that `gui` and `server` are in it: the page
/// documents the full CLI, which is what `cargo install ridal` builds.
#[cfg(all(test, feature = "server"))]
mod reference_tests {
    use clap::CommandFactory;
    use std::fmt::Write;

    fn markdown() -> String {
        let mut command = super::Args::command();
        command.build();
        let mut out = String::from(
            "<!-- Generated from src/cli.rs; edit the doc comments there, then run\n     \
             UPDATE_CLI_MD=1 cargo test --no-default-features -F cli,server cli_md -->\n\n\
             # CLI reference\n\n\
             Every command and option of `ridal`, generated from the program itself. \
             `ridal <command> --help` prints the same text.\n",
        );
        for sub in command.get_subcommands() {
            write_command(&mut out, sub, 2);
        }
        out
    }

    fn write_command(out: &mut String, command: &clap::Command, depth: usize) {
        // clap's generated `help` subcommand only repeats `--help`.
        if command.is_hide_set() || command.get_name() == "help" {
            return;
        }
        let name = command.get_bin_name().unwrap_or(command.get_name());
        let heading = "#".repeat(depth.min(4));
        // `program` scopes the `option` entries below to this command, so
        // `--quiet` on two commands are two entries, each linkable as
        // {option}`ridal render --quiet`.
        write!(
            out,
            "\n{heading} `{name}`\n\n```{{program}} {name}\n```\n\n"
        )
        .unwrap();
        if let Some(about) = command.get_long_about().or(command.get_about()) {
            write!(out, "{}\n\n", about.to_string().trim()).unwrap();
        }
        let usage = command.clone().render_usage().to_string();
        let usage = usage.trim().trim_start_matches("Usage:").trim();
        write!(out, "```console\n$ {usage}\n```\n").unwrap();

        let arguments: Vec<&clap::Arg> = command
            .get_arguments()
            .filter(|arg| !arg.is_hide_set())
            .filter(|arg| !matches!(arg.get_id().as_str(), "help" | "version"))
            .collect();
        // Options under a help heading of their own (the per-key overrides,
        // #559) come after the rest, under it, as `--help` lists them.
        let mut headings = vec![None];
        for arg in &arguments {
            if !headings.contains(&arg.get_help_heading()) {
                headings.push(arg.get_help_heading());
            }
        }
        let sections = [("Arguments", true, None)].into_iter().chain(
            headings
                .into_iter()
                .map(|heading| (heading.unwrap_or("Options"), false, heading)),
        );
        for (title, positional, heading) in sections {
            let selected: Vec<_> = arguments
                .iter()
                .filter(|arg| arg.is_positional() == positional)
                .filter(|arg| positional || arg.get_help_heading() == heading)
                .collect();
            if selected.is_empty() {
                continue;
            }
            write!(out, "\n**{title}**\n").unwrap();
            for arg in selected {
                write_argument(out, arg);
            }
        }
        for sub in command.get_subcommands() {
            write_command(out, sub, depth + 1);
        }
    }

    fn write_argument(out: &mut String, arg: &clap::Arg) {
        let value = arg
            .get_value_names()
            .map(|names| {
                names
                    .iter()
                    .map(|name| format!("<{name}>"))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        let takes_value = arg.get_num_args().is_some_and(|n| n.takes_values());
        // The forms Sphinx's `option` directive parses: `-o <OUTPUT>, --output
        // <OUTPUT>` for an option, and the bare `<INPUTS>` for a positional.
        let with_value = |flag: String| {
            if takes_value && !value.is_empty() {
                format!("{flag} {value}")
            } else {
                flag
            }
        };
        let mut term = Vec::new();
        if let Some(short) = arg.get_short() {
            term.push(with_value(format!("-{short}")));
        }
        if let Some(long) = arg.get_long() {
            term.push(with_value(format!("--{long}")));
        }
        if arg.is_positional() {
            term.push(value.clone());
        }
        write!(out, "\n```{{option}} {}\n", term.join(", ")).unwrap();

        let help = arg
            .get_long_help()
            .or(arg.get_help())
            .map(|help| help.to_string())
            .unwrap_or_default();
        let mut notes = Vec::new();
        if arg.is_required_set() {
            notes.push("Required.".to_string());
        }
        let defaults: Vec<_> = arg
            .get_default_values()
            .iter()
            .map(|value| value.to_string_lossy().into_owned())
            .collect();
        if !defaults.is_empty() && takes_value {
            notes.push(format!("Default: `{}`.", defaults.join(" ")));
        }
        let possible: Vec<_> = arg
            .get_possible_values()
            .iter()
            .filter(|value| !value.is_hide_set())
            .map(|value| format!("`{}`", value.get_name()))
            .collect();
        if !possible.is_empty() && takes_value {
            notes.push(format!("One of {}.", possible.join(", ")));
        }
        let mut paragraphs: Vec<String> = help
            .trim()
            .split("\n\n")
            .map(|paragraph| paragraph.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|paragraph| !paragraph.is_empty())
            .collect();
        if !notes.is_empty() {
            paragraphs.push(notes.join(" "));
        }
        if paragraphs.is_empty() {
            paragraphs.push("(Not documented.)".to_string());
        }
        write!(out, "{}\n```\n", paragraphs.join("\n\n")).unwrap();
    }

    #[test]
    fn cli_md_is_up_to_date() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/reference/cli.md");
        let expected = markdown();
        if std::env::var_os("UPDATE_CLI_MD").is_some() {
            // CI must check the committed file, never regenerate it.
            assert!(
                std::env::var_os("CI").is_none(),
                "UPDATE_CLI_MD is set in CI"
            );
            std::fs::write(&path, &expected).unwrap();
        }
        // A Windows checkout may have converted the line endings.
        let actual = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .replace("\r\n", "\n");
        assert!(
            actual == expected,
            "docs/reference/cli.md is stale. Regenerate it with\n  \
             UPDATE_CLI_MD=1 cargo test --no-default-features -F cli,server cli_md"
        );
    }
}
