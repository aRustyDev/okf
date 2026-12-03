use clap::{CommandFactory, Parser, Subcommand};
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

mod affected;
mod config_write;
mod download;
mod embedding;
mod extra;
mod lore_sync;
mod remote_search;
mod remote_view;
mod semantic_search;
mod server;
mod store;
mod templates;
mod tui;
mod validation;
mod wiki;
mod wiki_generate;

#[derive(Parser)]
#[command(name = "okf", version, about = "Open Knowledge Format tools")]
struct Cli {
    /// OpenLore manifest to use for graph queries.
    #[arg(long, global = true)]
    lore: Option<PathBuf>,
    /// Root directory containing OpenLore source paths.
    #[arg(long, global = true)]
    source_root: Option<PathBuf>,
    /// Select every visible root in the OpenLore manifest.
    #[arg(long, global = true)]
    all: bool,
    /// Read one projected root from the authenticated OpenLore server.
    #[arg(long, global = true, requires = "lore", conflicts_with_all = ["all", "source_root"])]
    lore_server: Option<String>,
    /// Server API prefix for an authenticated projected root.
    #[arg(long, global = true, requires = "lore_server")]
    lore_api_path: Option<String>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Initialize an OKF v0.3 bundle.
    Init {
        path: PathBuf,
        #[arg(long, value_parser = ["catalog"])]
        layout: Option<String>,
    },
    /// Create a concept from its type-specific template.
    New {
        /// Bundle-relative concept path, with or without .md.
        target: String,
        /// Exact OKF type and corresponding template filename.
        #[arg(long = "type")]
        kind: String,
        /// Bundle path; defaults to the configured context.
        #[arg(long)]
        bundle: Option<String>,
    },
    /// Generate managed directory indexes.
    Index {
        bundle: PathBuf,
        #[arg(long)]
        strict: bool,
        #[arg(long)]
        check: bool,
    },
    /// Show build and format versions.
    Version,
    /// Generate completion definitions for a shell.
    Completions { shell: clap_complete::Shell },
    /// Inspect and install matching Ladybug search extensions.
    Extensions {
        #[command(subcommand)]
        command: ExtensionCommand,
    },
    /// Install the pinned local semantic embedding model.
    Model {
        #[command(subcommand)]
        command: ModelCommand,
    },
    /// Explicitly synchronize snapshots with an OpenLore server.
    Lore {
        #[command(subcommand)]
        command: LoreCommand,
    },
    /// Browse a bundle in a terminal.
    Tui { bundle: Option<String> },
    /// Serve a bundle on loopback.
    #[command(alias = "server")]
    Serve {
        bundle: Option<String>,
        #[arg(long, default_value = "127.0.0.1")]
        bind: String,
        #[arg(short, long, default_value_t = 8808)]
        port: u16,
    },
    /// Inspect effective configuration and its sources.
    Config {
        #[command(subcommand)]
        command: Option<ConfigCommand>,
    },
    /// Inspect the graph of a standalone bundle.
    Graph { bundle: Option<String> },
    /// Report concept graph statistics.
    Stats { bundle: Option<String> },
    /// Explain documents affected by Git changes and reverse dependencies.
    Affected {
        bundle: Option<String>,
        /// Compare the working tree to this commit.
        #[arg(long, default_value = "HEAD")]
        base: String,
    },
    /// Connect a codebase wiki's provenance to its Git repository.
    Wiki {
        #[command(subcommand)]
        command: WikiCommand,
    },
    /// Audit Markdown navigation from the bundle entry point.
    Audit {
        bundle: Option<String>,
        #[arg(long, default_value = "SKILL.md")]
        entry: String,
    },
    /// Show all reference occurrences that point to a bundle file.
    Backlinks {
        first: String,
        target: Option<String>,
    },
    /// Read the original Markdown and metadata for a concept.
    #[command(alias = "show")]
    Read {
        first: String,
        target: Option<String>,
    },
    /// List incoming concept dependents.
    Deps {
        /// Target, or bundle when a second positional target is supplied.
        first: String,
        target: Option<String>,
        /// Select a bundle explicitly when using the one-target form.
        #[arg(long, conflicts_with = "target")]
        bundle: Option<String>,
        /// Include indirect dependents.
        #[arg(long)]
        transitive: bool,
        /// Include dependents up to this many edges away.
        #[arg(long)]
        depth: Option<usize>,
    },
    /// Group concepts by directory with metadata and graph degrees.
    Catalog { bundle: Option<String> },
    /// Show authored directory indexes and synthesized directory contents.
    Map { bundle: Option<String> },
    /// Describe the command grammar as JSON.
    Schema { command: Option<String> },
    /// List concepts and connectivity facets.
    List {
        first: Option<String>,
        second: Option<PathBuf>,
        #[arg(long)]
        bundle: Option<PathBuf>,
    },
    /// Validate a bundle against OKF v0.3.
    Validate {
        bundle: PathBuf,
        #[arg(long, value_parser = ["text", "json", "sarif"], default_value = "json")]
        format: String,
        #[arg(long)]
        exit_zero: bool,
    },
    /// Check recommended metadata.
    Lint {
        bundle: PathBuf,
        #[arg(long, value_parser = ["text", "json", "sarif"], default_value = "json")]
        format: String,
    },
    /// Search concepts by metadata and literal text.
    Search(Box<SearchArgs>),
}

#[derive(clap::Args)]
struct SearchArgs {
    bundle: Option<PathBuf>,
    #[arg(long = "type")]
    types: Vec<String>,
    #[arg(long = "tag")]
    tags: Vec<String>,
    #[arg(long = "status")]
    statuses: Vec<String>,
    #[arg(long)]
    text: Option<String>,
    /// Find documents using the Ladybug BM25 index.
    #[arg(long, conflicts_with_all = ["text", "semantic"])]
    fts: Option<String>,
    /// Find semantically similar documents with the configured local model.
    #[arg(long, conflicts_with_all = ["text", "fts"])]
    semantic: Option<String>,
    /// Directory containing verified Ladybug extension binaries.
    #[arg(long)]
    extensions_dir: Option<PathBuf>,
    /// Directory containing the pinned local model files.
    #[arg(long)]
    model_dir: Option<PathBuf>,
    #[arg(long, value_parser = ["fresh", "stale", "unset", "invalid"])]
    freshness: Option<String>,
    /// Evaluate freshness at a fixed RFC 3339 instant.
    #[arg(long)]
    at: Option<String>,
    #[arg(long, default_value_t = 50)]
    limit: usize,
    #[arg(long, default_value_t = 0)]
    offset: usize,
}

#[derive(Subcommand)]
enum ConfigCommand {
    /// Show merged settings and their source history.
    Show,
    /// Set the default bundle context.
    Set {
        #[arg(value_parser = ["context"])]
        key: String,
        value: String,
        #[arg(long, value_parser = ["project", "user"])]
        scope: Option<String>,
    },
}

#[derive(Subcommand)]
enum WikiCommand {
    /// Generate an immutable wiki from a Git commit.
    Generate {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Destination directory, which must not already contain a different wiki.
        #[arg(long)]
        output: PathBuf,
        #[arg(long, default_value = "HEAD")]
        rev: String,
        /// Override the Git origin used for source links.
        #[arg(long)]
        remote: Option<String>,
        #[arg(long, value_parser = ["github", "gitlab"], default_value = "github")]
        remote_style: String,
        /// Plan without writing; return 1 if creation is needed.
        #[arg(long)]
        check: bool,
    },
    /// Find concepts that cite a repository-relative source file.
    Source {
        path: String,
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long)]
        bundle: Option<String>,
        /// Override the Git origin used to match blob URLs.
        #[arg(long)]
        remote: Option<String>,
        #[arg(long)]
        transitive: bool,
    },
    /// Find cited source paths changed since a Git commit.
    Changed {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long)]
        bundle: Option<String>,
        #[arg(long, default_value = "HEAD")]
        base: String,
        #[arg(long)]
        remote: Option<String>,
        #[arg(long)]
        transitive: bool,
    },
}

#[derive(Subcommand)]
enum ExtensionCommand {
    /// List official artifact URLs and checksums for this platform.
    Info,
    /// Install previously downloaded, checksum-verified extensions.
    Install {
        #[arg(
            long,
            conflicts_with = "download",
            required_unless_present = "download"
        )]
        source: Option<PathBuf>,
        #[arg(long, conflicts_with = "source")]
        download: bool,
        #[arg(long)]
        destination: PathBuf,
        #[arg(long)]
        vector: bool,
    },
}

#[derive(Subcommand)]
enum ModelCommand {
    /// Install the pinned model from a local directory or explicit download.
    Install {
        #[arg(
            long,
            conflicts_with = "download",
            required_unless_present = "download"
        )]
        source: Option<PathBuf>,
        #[arg(long, conflicts_with = "source")]
        download: bool,
        #[arg(long)]
        destination: PathBuf,
    },
}

#[derive(clap::Args)]
struct LoreRemote {
    /// OpenLore server base URL (HTTPS, or loopback HTTP).
    #[arg(long)]
    server: String,
    /// OpenLore JSON API path.
    #[arg(long, default_value = "api")]
    api_path: String,
    /// Docstore path, such as git/github.com/team/repo.
    #[arg(long)]
    store: String,
}

#[derive(Subcommand)]
enum LoreCommand {
    /// Read the current server-authorized snapshot without persisting it.
    Pull {
        #[command(flatten)]
        remote: LoreRemote,
        /// Write one authorized file's bytes to stdout.
        #[arg(long, conflicts_with = "graph")]
        file: Option<String>,
        /// Analyze the authorized store root as a temporary OKF bundle.
        #[arg(long)]
        graph: bool,
    },
    /// Explicitly upload a local tree to the server docstore.
    Push {
        #[command(flatten)]
        remote: LoreRemote,
        /// Local source directory (its hidden files are excluded).
        #[arg(long)]
        source: PathBuf,
        /// Report the server's missing blobs without uploading or committing.
        #[arg(long)]
        dry_run: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let selection = Selection {
        lore: cli.lore,
        source_root: cli.source_root,
        all: cli.all,
        lore_server: cli.lore_server,
        lore_api_path: cli.lore_api_path,
    };
    if selection.lore_server.is_some() && (selection.all || selection.source_root.is_some()) {
        eprintln!("error: --lore-server cannot be combined with --all or --source-root");
        return ExitCode::from(4);
    }
    if selection.lore_server.is_some()
        && !matches!(
            cli.command.as_ref(),
            Some(Command::Graph { .. } | Command::Search(_) | Command::Serve { .. })
        )
    {
        eprintln!(
            "error: authenticated projected views currently support graph, search and serve only"
        );
        return ExitCode::from(4);
    }
    match cli.command {
        Some(Command::Init { path, layout }) => {
            if !standalone_selection(&selection) {
                return ExitCode::from(4);
            }
            match initialize(&path, layout.as_deref()) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("error: {error}");
                    ExitCode::from(2)
                }
            }
        }
        Some(Command::New {
            target,
            kind,
            bundle,
        }) => {
            if !standalone_selection(&selection) {
                return ExitCode::from(4);
            }
            let result = resolve_standalone(bundle.as_deref())
                .and_then(|root| templates::create(&root, &target, &kind));
            match result {
                Ok(data) => {
                    println!(
                        "{}",
                        serde_json::json!({"schema":"okf.new.v1", "command":"new", "data":data, "findings":[]})
                    );
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!("error: {error}");
                    ExitCode::from(2)
                }
            }
        }
        Some(Command::Index {
            bundle,
            strict,
            check,
        }) => {
            if !standalone_selection(&selection) {
                return ExitCode::from(4);
            }
            index_command(&bundle, strict, check)
        }
        Some(Command::Version) => {
            println!("okf {} (OKF 0.3)", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some(Command::Completions { shell }) => {
            clap_complete::generate(shell, &mut Cli::command(), "okf", &mut io::stdout());
            ExitCode::SUCCESS
        }
        Some(Command::Extensions { command }) => extensions_command(command),
        Some(Command::Model { command }) => model_command(command),
        Some(Command::Lore { command }) => {
            if !standalone_selection(&selection) {
                return ExitCode::from(4);
            }
            lore_command(command)
        }
        Some(Command::Tui { bundle }) => {
            if !standalone_selection(&selection) {
                return ExitCode::from(4);
            }
            run_tui(&selection, bundle.as_deref())
        }
        Some(Command::Serve { bundle, bind, port }) => {
            if selection.lore_server.is_some() {
                match load_remote_view(&selection, bundle.as_deref()) {
                    Ok(view) => server::run_remote(view, &bind, port),
                    Err(error) => {
                        eprintln!("error: {error}");
                        ExitCode::from(2)
                    }
                }
            } else if selection.lore.is_some() {
                let result = (|| -> Result<_, Box<dyn std::error::Error>> {
                    let cwd = std::env::current_dir()?;
                    let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not set")?);
                    let config = okf_engine::config::load(&cwd, &home, None)?;
                    let view = load_lore_with_config(&selection, bundle.as_deref(), &config)?;
                    Ok((view, cwd, home, config.settings.lore))
                })();
                match result {
                    Ok((view, cwd, home, config)) => {
                        server::run_lore(view, cwd, home, config, &bind, port)
                    }
                    Err(error) => {
                        eprintln!("error: {error}");
                        ExitCode::from(2)
                    }
                }
            } else {
                if !standalone_selection(&selection) {
                    return ExitCode::from(4);
                }
                match resolve_standalone(bundle.as_deref()) {
                    Ok(bundle) => server::run(&bundle, &bind, port),
                    Err(error) => {
                        eprintln!("error: {error}");
                        ExitCode::from(4)
                    }
                }
            }
        }
        Some(Command::Config {
            command: Some(ConfigCommand::Show),
        }) => match show_config() {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("error: {error}");
                ExitCode::from(2)
            }
        },
        Some(Command::Config {
            command:
                Some(ConfigCommand::Set {
                    key: _,
                    value,
                    scope,
                }),
        }) => {
            let result = (|| -> Result<serde_json::Value, Box<dyn std::error::Error>> {
                let cwd = std::env::current_dir()?;
                let home = std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .ok_or("HOME is not set")?;
                let scope = match scope.as_deref() {
                    Some("project") => config_write::Scope::Project,
                    Some("user") => config_write::Scope::User,
                    _ => config_write::Scope::Auto,
                };
                config_write::set_context(&cwd, &home, &value, scope)
            })();
            match result {
                Ok(data) => {
                    println!("{}", serde_json::to_string_pretty(&data).unwrap());
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!("error: {error}");
                    ExitCode::from(2)
                }
            }
        }
        Some(Command::Config { command: None }) => {
            if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
                eprintln!("error: config editor requires a terminal; use config show in scripts");
                ExitCode::from(4)
            } else {
                let result = (|| -> Result<(), Box<dyn std::error::Error>> {
                    let cwd = std::env::current_dir()?;
                    let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not set")?);
                    tui::run_config(&cwd, &home)?;
                    Ok(())
                })();
                match result {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(error) => {
                        eprintln!("error: {error}");
                        ExitCode::from(2)
                    }
                }
            }
        }
        Some(Command::Graph { bundle }) => {
            graph_command(&selection, bundle.as_deref(), "graph", None)
        }
        Some(Command::Stats { bundle }) => {
            graph_command(&selection, bundle.as_deref(), "stats", None)
        }
        Some(Command::Affected { bundle, base }) => {
            if !standalone_selection(&selection) {
                return ExitCode::from(4);
            }
            let result = resolve_standalone(bundle.as_deref())
                .and_then(|root| affected::affected(&root, &base).map(|data| (root, data)));
            match result {
                Ok((root, data)) => {
                    println!("{}", serde_json::to_string_pretty(&serde_json::json!({
                        "schema": "okf.affected.v1", "command": "affected", "bundles": [root], "data": data, "findings": []
                    })).expect("affected output serializes"));
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!("error: {error}");
                    ExitCode::from(2)
                }
            }
        }
        Some(Command::Wiki { command }) => {
            let (bundle, result) = match command {
                WikiCommand::Generate {
                    repo,
                    output,
                    rev,
                    remote,
                    remote_style,
                    check,
                } => {
                    if !standalone_selection(&selection) {
                        return ExitCode::from(4);
                    }
                    let result = wiki_generate::generate(
                        &repo,
                        &output,
                        &rev,
                        remote.as_deref(),
                        &remote_style,
                        check,
                    );
                    (Some(output.to_string_lossy().into_owned()), result)
                }
                WikiCommand::Source {
                    path,
                    repo,
                    bundle,
                    remote,
                    transitive,
                } => {
                    let result = load_graph(&selection, bundle.as_deref()).and_then(|graph| {
                        wiki::source(&graph, &repo, &path, remote.as_deref(), transitive)
                    });
                    (bundle, result)
                }
                WikiCommand::Changed {
                    repo,
                    bundle,
                    base,
                    remote,
                    transitive,
                } => {
                    let result = load_graph(&selection, bundle.as_deref()).and_then(|graph| {
                        wiki::changed(&graph, &repo, &base, remote.as_deref(), transitive)
                    });
                    (bundle, result)
                }
            };
            match result {
                Ok(data) => {
                    let changes_needed = data.get("check").and_then(serde_json::Value::as_bool)
                        == Some(true)
                        && data.get("state").and_then(serde_json::Value::as_str) == Some("missing");
                    println!("{}", serde_json::to_string_pretty(&serde_json::json!({"schema":"okf.wiki.v1", "command":"wiki", "bundle":bundle, "data":data})).expect("wiki output serializes"));
                    if changes_needed {
                        ExitCode::from(1)
                    } else {
                        ExitCode::SUCCESS
                    }
                }
                Err(error) => {
                    eprintln!("error: {error}");
                    ExitCode::from(2)
                }
            }
        }
        Some(Command::Audit { bundle, entry }) => {
            graph_command(&selection, bundle.as_deref(), "audit", Some(&entry))
        }
        Some(Command::Backlinks { first, target }) => {
            let (bundle, target) = split_bundle_target(first, target);
            query_command(&selection, bundle.as_deref(), "backlinks", &target, None)
        }
        Some(Command::Read { first, target }) => {
            let (bundle, target) = split_bundle_target(first, target);
            query_command(&selection, bundle.as_deref(), "read", &target, None)
        }
        Some(Command::Deps {
            first,
            target,
            bundle,
            transitive,
            depth,
        }) => {
            if depth == Some(0) {
                eprintln!("error: depth must be greater than zero");
                return ExitCode::from(2);
            }
            let (positional_bundle, target) = split_bundle_target(first, target);
            let bundle = bundle.or(positional_bundle);
            let traversal = if transitive || depth.is_some() {
                Some(depth)
            } else {
                None
            };
            query_command(&selection, bundle.as_deref(), "deps", &target, traversal)
        }
        Some(Command::Catalog { bundle }) => {
            extra_command(&selection, bundle.as_deref(), "catalog")
        }
        Some(Command::Map { bundle }) => extra_command(&selection, bundle.as_deref(), "map"),
        Some(Command::Schema { command }) => {
            match extra::schema(Cli::command(), command.as_deref()) {
                Ok(data) => {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "schema": "okf.schema.v1", "command": "schema", "data": data
                        }))
                        .unwrap()
                    );
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!("error: {error}");
                    ExitCode::from(2)
                }
            }
        }
        Some(Command::List {
            first,
            second,
            bundle,
        }) => {
            let facets = ["tags", "types", "dirs", "orphans", "no-inbound"];
            let is_facet = first
                .as_deref()
                .is_some_and(|value| facets.contains(&value));
            let facet = if is_facet {
                first.as_deref().unwrap()
            } else {
                "concepts"
            };
            if (!is_facet && second.is_some())
                || (bundle.is_some() && (second.is_some() || (!is_facet && first.is_some())))
            {
                eprintln!("error: conflicting bundle arguments");
                return ExitCode::from(4);
            }
            let positional = if is_facet {
                second
            } else {
                first.as_ref().map(PathBuf::from)
            };
            let root = bundle.or(positional);
            query_command(
                &selection,
                root.as_deref().and_then(Path::to_str),
                "list",
                facet,
                None,
            )
        }
        Some(Command::Validate {
            bundle,
            format,
            exit_zero,
        }) => {
            if !standalone_selection(&selection) {
                return ExitCode::from(4);
            }
            validation::run(&bundle, false, &format, exit_zero)
        }
        Some(Command::Lint { bundle, format }) => {
            if !standalone_selection(&selection) {
                return ExitCode::from(4);
            }
            validation::run(&bundle, true, &format, false)
        }
        Some(Command::Search(args)) => search_command(&selection, *args),
        None => {
            if io::stdin().is_terminal() && io::stdout().is_terminal() && selection.lore.is_none() {
                if let Ok(graph) = load_graph(&selection, None) {
                    return match tui::run(&graph) {
                        Ok(()) => ExitCode::SUCCESS,
                        Err(error) => {
                            eprintln!("error: {error}");
                            ExitCode::from(2)
                        }
                    };
                }
            }
            let mut command = Cli::command();
            if let Err(error) = command.print_help() {
                eprintln!("error: {error}");
                return ExitCode::from(2);
            }
            if io::stdout().is_terminal() {
                println!();
            }
            ExitCode::SUCCESS
        }
    }
}

fn extensions_command(command: ExtensionCommand) -> ExitCode {
    use okf_store::search::official_artifacts;
    let result: Result<serde_json::Value, Box<dyn std::error::Error>> = (|| match command {
        ExtensionCommand::Info => {
            let artifacts = official_artifacts()?;
            Ok(
                serde_json::json!({"version":okf_store::search::EXTENSION_VERSION,"artifacts":artifacts.into_iter().map(|artifact| serde_json::json!({"name":artifact.name,"url":artifact.url,"sha256":artifact.sha256})).collect::<Vec<_>>() }),
            )
        }
        ExtensionCommand::Install {
            source,
            destination,
            vector,
            download,
        } => {
            let paths = if download {
                download::download_extensions(&destination, vector)?
            } else {
                download::install_extensions(
                    source.as_deref().expect("source required by clap"),
                    &destination,
                    vector,
                )?
            };
            Ok(serde_json::json!({"fts":paths.fts,"vector":paths.vector}))
        }
    })();
    match result {
        Ok(data) => {
            println!("{}", serde_json::to_string_pretty(&data).unwrap());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(2)
        }
    }
}

fn model_command(command: ModelCommand) -> ExitCode {
    let ModelCommand::Install {
        source,
        download,
        destination,
    } = command;
    let result = if download {
        download::download_model(&destination)
    } else {
        download::install_model(
            source.as_deref().expect("source required by clap"),
            &destination,
        )
    };
    match result {
        Ok(()) => {
            println!(
                "{}",
                serde_json::json!({"model":embedding::MODEL_ID,"dimension":embedding::DIMENSIONS,"directory":destination})
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(2)
        }
    }
}

struct LoreOutputBuffer(Vec<u8>);

impl Write for LoreOutputBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        const LIMIT: usize = 64 * 1024 * 1024;
        if bytes.len() > LIMIT.saturating_sub(self.0.len()) {
            return Err(io::Error::other("OpenLore output exceeds 64 MiB"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn lore_command(command: LoreCommand) -> ExitCode {
    let result = (|| -> Result<(), Box<dyn std::error::Error>> {
        let token = std::env::var("OKF_OPENLORE_TOKEN")
            .map_err(|_| "OKF_OPENLORE_TOKEN must contain a server-issued bearer token")?;
        let options = |remote: LoreRemote| lore_sync::Options {
            server: remote.server,
            api_path: remote.api_path,
            store: remote.store,
        };
        match command {
            LoreCommand::Push {
                remote,
                source,
                dry_run,
            } => {
                let data = lore_sync::push(&options(remote), &token, &source, dry_run)?;
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &serde_json::json!({"schema":"okf.lore.push.v1", "data":data})
                    )?
                );
            }
            LoreCommand::Pull {
                remote,
                file,
                graph,
            } => {
                let options = options(remote);
                let snapshot = lore_sync::pull(&options, &token)?;
                if let Some(file) = file {
                    let data = snapshot
                        .files
                        .get(&file)
                        .ok_or("file not in authorized snapshot")?;
                    snapshot.verify(&options, &token)?;
                    io::stdout().write_all(data)?;
                } else {
                    let data = if graph {
                        serde_json::to_value(okf_engine::graph::Graph::load_memory(
                            &snapshot.files,
                        )?)?
                    } else {
                        serde_json::json!({"files":snapshot.files.iter().map(|(path, bytes)| serde_json::json!({"path":path,"size":bytes.len()})).collect::<Vec<_>>()})
                    };
                    let mut output = LoreOutputBuffer(Vec::new());
                    serde_json::to_writer_pretty(
                        &mut output,
                        &serde_json::json!({"schema":"okf.lore.pull.v1", "identity":snapshot.identity, "store":options.store, "snapshot":snapshot.snapshot, "data":data}),
                    )?;
                    snapshot.verify(&options, &token)?;
                    output.write_all(b"\n")?;
                    io::stdout().write_all(&output.0)?;
                }
            }
        }
        Ok(())
    })();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(2)
        }
    }
}

fn search_command(selection: &Selection, args: SearchArgs) -> ExitCode {
    let SearchArgs {
        bundle,
        types,
        tags,
        statuses,
        text,
        fts,
        semantic,
        extensions_dir,
        model_dir,
        freshness,
        at,
        limit,
        offset,
    } = args;
    let evaluated_at = match at {
        Some(value) => match time::OffsetDateTime::parse(
            &value,
            &time::format_description::well_known::Rfc3339,
        ) {
            Ok(at) => at,
            Err(error) => {
                eprintln!("error: invalid --at: {error}");
                return ExitCode::from(4);
            }
        },
        None => time::OffsetDateTime::now_utc(),
    };
    let freshness = freshness.as_deref().map(|value| match value {
        "fresh" => okf_engine::search::Freshness::Fresh,
        "stale" => okf_engine::search::Freshness::Stale,
        "unset" => okf_engine::search::Freshness::Unset,
        "invalid" => okf_engine::search::Freshness::Invalid,
        _ => unreachable!(),
    });
    let bundle = match bundle
        .as_deref()
        .map(|path| path.to_str().ok_or("bundle selector is not UTF-8"))
        .transpose()
    {
        Ok(bundle) => bundle,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(4);
        }
    };
    if selection.lore_server.is_some() {
        let filters = okf_engine::search::SearchFilters {
            types,
            tags,
            statuses,
            text,
            freshness,
            limit: Some(limit),
            offset,
        };
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let view = load_remote_view(selection, bundle)?;
            let data = if fts.is_some() || semantic.is_some() {
                let (configured_extensions, configured_model) = configured_search_paths()?;
                let extensions_dir = extensions_dir
                    .or(configured_extensions)
                    .ok_or("set model.extensions_dir or pass --extensions-dir")?;
                let model_dir = model_dir.or(configured_model);
                let mode = if let Some(query) = fts.as_deref() {
                    semantic_search::Mode::FullText(query)
                } else {
                    semantic_search::Mode::Semantic {
                        query: semantic.as_deref().expect("semantic query present"),
                        model_dir: model_dir
                            .as_deref()
                            .ok_or("set model.path or pass --model-dir")?,
                    }
                };
                remote_search::run(
                    &view.graph,
                    &view.bodies,
                    &view.snapshot_id,
                    &filters,
                    evaluated_at,
                    &extensions_dir,
                    mode,
                )?
            } else {
                let page =
                    okf_engine::search::literal(&view.graph, &view.bodies, &filters, evaluated_at)?;
                serde_json::json!({"mode":"literal", "snapshot":view.snapshot_id, "evaluated_at":evaluated_at.format(&time::format_description::well_known::Rfc3339)?, "total":page.total, "limit":page.limit, "offset":page.offset, "items":page.items})
            };
            emit_remote(&view, "search", data)
        })();
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("error: {error}");
                ExitCode::from(2)
            }
        };
    }
    let view = match load_search_view(selection, bundle) {
        Ok(view) => view,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(2);
        }
    };
    use store::SearchView;
    if fts.is_some() || semantic.is_some() {
        let configured = match configured_search_paths() {
            Ok(paths) => paths,
            Err(error) => {
                eprintln!("error: {error}");
                return ExitCode::from(2);
            }
        };
        let extensions_dir = extensions_dir.or(configured.0);
        let model_dir = model_dir.or(configured.1);
        let Some(extensions_dir) = extensions_dir else {
            eprintln!(
                "error: set model.extensions_dir or pass --extensions-dir with the verified Ladybug extensions"
            );
            return ExitCode::from(2);
        };
        let model_path = model_dir.as_deref();
        if semantic.is_some() && model_path.is_none() {
            eprintln!(
                "error: set model.path or pass --model-dir with the pinned local embedding model"
            );
            return ExitCode::from(2);
        }
        let filters = okf_engine::search::SearchFilters {
            types,
            tags,
            statuses,
            freshness,
            limit: Some(limit),
            offset,
            ..Default::default()
        };
        let extensions = okf_store::search::ExtensionPaths {
            fts: extensions_dir.join("libfts.lbug_extension"),
            vector: semantic
                .as_ref()
                .map(|_| extensions_dir.join("libvector.lbug_extension")),
        };
        let mode = if let Some(query) = fts.as_deref() {
            semantic_search::Mode::FullText(query)
        } else {
            semantic_search::Mode::Semantic {
                query: semantic.as_deref().unwrap(),
                model_dir: model_path.unwrap(),
            }
        };
        let data = match semantic_search::run(&view, &filters, evaluated_at, &extensions, mode) {
            Ok(data) => data,
            Err(error) => {
                eprintln!("error: {error}");
                return ExitCode::from(2);
            }
        };
        let output = serde_json::json!({"schema":"okf.search.v1", "command":"search", "bundles":[view.graph().root], "data":data, "findings":view.graph().findings});
        println!("{}", serde_json::to_string_pretty(&output).unwrap());
        return ExitCode::SUCCESS;
    }
    let filters = okf_engine::search::SearchFilters {
        types,
        tags,
        statuses,
        text,
        freshness,
        limit: Some(limit),
        offset,
    };
    let page =
        match okf_engine::search::literal(view.graph(), view.bodies(), &filters, evaluated_at) {
            Ok(page) => page,
            Err(error) => {
                eprintln!("error: {error}");
                return ExitCode::from(4);
            }
        };
    if let Err(error) = view.verify_source() {
        eprintln!("error: {error}");
        return ExitCode::from(2);
    }
    let mut data = serde_json::to_value(page).expect("search page serializes");
    data["mode"] = serde_json::json!("literal");
    data["generation"] = serde_json::json!(view.refresh().generation);
    data["evaluated_at"] = serde_json::json!(evaluated_at
        .format(&time::format_description::well_known::Rfc3339)
        .expect("RFC 3339 timestamp"));
    let output = serde_json::json!({"schema":"okf.search.v1", "command":"search", "bundles":[view.graph().root], "data":data, "findings":view.graph().findings});
    println!("{}", serde_json::to_string_pretty(&output).unwrap());
    ExitCode::SUCCESS
}

fn configured_search_paths(
) -> Result<(Option<PathBuf>, Option<PathBuf>), Box<dyn std::error::Error>> {
    let cwd = std::env::current_dir()?;
    let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not set")?);
    let config = okf_engine::config::load(&cwd, &home, None)?;
    let get = |key: &str| {
        config
            .settings
            .model
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(PathBuf::from)
    };
    Ok((get("extensions_dir"), get("path")))
}

fn run_tui(selection: &Selection, bundle: Option<&str>) -> ExitCode {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        eprintln!("error: tui requires a terminal");
        return ExitCode::from(4);
    }
    match load_graph(selection, bundle).and_then(|graph| tui::run(&graph).map_err(Into::into)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(2)
        }
    }
}

fn index_command(bundle: &Path, strict: bool, check: bool) -> ExitCode {
    if !check {
        if let Err(error) = okf_engine::index::recover_index(bundle) {
            eprintln!("error: {error}");
            return ExitCode::from(2);
        }
    }
    match validation::bundle_conformant(bundle) {
        Ok(true) => {}
        Ok(false) => {
            eprintln!("error: bundle has conformance errors");
            return ExitCode::from(1);
        }
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(2);
        }
    }
    let graph = match okf_engine::graph::Graph::load(bundle) {
        Ok(graph) => graph,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(2);
        }
    };
    let plan = match okf_engine::index::plan_index(&graph, strict) {
        Ok(plan) => plan,
        Err(error) => {
            eprintln!("error: {error}");
            return match error {
                okf_engine::index::IndexError::InvalidBundle
                | okf_engine::index::IndexError::StructuralFindings => ExitCode::from(1),
                _ => ExitCode::from(2),
            };
        }
    };
    let changes: Vec<_> = plan
        .changed_paths()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let backups = if !check {
        match plan.apply_with_backups() {
            Ok(report) => report.backups,
            Err(error) => {
                eprintln!("error: {error}");
                return ExitCode::from(2);
            }
        }
    } else {
        Vec::new()
    };
    // Refresh the derived reference graph after authored indexes are published,
    // so backlink queries and subsequent graph operations see the new state.
    // A check run never publishes either authored or derived files.
    let generation = if check {
        None
    } else {
        match store::load_standalone(bundle) {
            Ok((_, refresh)) => Some(serde_json::json!({
                "id": refresh.generation,
                "cache": refresh.directory,
                "changed": refresh.changed,
                "parsed_documents": refresh.parsed_documents,
            })),
            Err(error) => {
                eprintln!(
                    "error: indexes were written, but refreshing the backlink graph failed: {error}"
                );
                return ExitCode::from(2);
            }
        }
    };
    let output = serde_json::json!({"schema":"okf.index.v1", "command":"index", "bundles":[graph.root], "data":{"changed_paths":changes, "backups":backups, "check":check, "generation":generation}, "findings":graph.findings});
    println!("{}", serde_json::to_string_pretty(&output).unwrap());
    if check && !changes.is_empty() {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn split_bundle_target(first: String, target: Option<String>) -> (Option<String>, String) {
    match target {
        Some(target) => (Some(first), target),
        None => (None, first),
    }
}

fn extra_command(selection: &Selection, bundle: Option<&str>, command: &str) -> ExitCode {
    use store::SearchView;
    let view = match load_search_view(selection, bundle) {
        Ok(view) => view,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(2);
        }
    };
    let graph = view.graph();
    let data = match command {
        "catalog" => match &view {
            SelectedView::Standalone(_) => extra::catalog(graph),
            SelectedView::Lore(view) => extra::catalog_scoped(graph, &view.roots),
        },
        "map" => match extra::map(graph) {
            Ok(data) => data,
            Err(error) => {
                eprintln!("error: {error}");
                return ExitCode::from(2);
            }
        },
        _ => unreachable!(),
    };
    if let Err(error) = view.verify_source() {
        eprintln!("error: {error}");
        return ExitCode::from(2);
    }
    let output = serde_json::json!({
        "schema": format!("okf.{command}.v1"), "command": command,
        "bundles": [graph.root], "data": data, "findings": graph.findings,
    });
    match serde_json::to_string_pretty(&output) {
        Ok(value) => {
            println!("{value}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(3)
        }
    }
}

fn query_command(
    selection: &Selection,
    bundle: Option<&str>,
    command: &str,
    argument: &str,
    traversal: Option<Option<usize>>,
) -> ExitCode {
    use store::SearchView;
    let view = match load_search_view(selection, bundle) {
        Ok(view) => view,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(2);
        }
    };
    let graph = view.graph();
    let data = if ["backlinks", "read", "deps"].contains(&command) {
        let argument_path = match &view {
            SelectedView::Standalone(_) => argument.to_owned(),
            SelectedView::Lore(lore_view) => {
                let display = argument.strip_prefix("lore:").unwrap_or(argument);
                let display = if display.starts_with('/') {
                    display.to_owned()
                } else if lore_view.roots.len() == 1 {
                    format!("{}/{}", lore_view.roots[0].trim_end_matches('/'), display)
                } else {
                    eprintln!("error: select a root or use a qualified OpenLore target");
                    return ExitCode::from(4);
                };
                format!("lore:{}", lore_view.lore.canonical_display(&display))
            }
        };
        let target = if graph.nodes.iter().any(|node| node.path == argument_path) {
            argument_path
        } else {
            format!("{argument_path}.md")
        };
        if !graph.nodes.iter().any(|node| node.path == target) {
            eprintln!("error: target not found: {argument}");
            return ExitCode::from(1);
        }
        match command {
            "backlinks" => {
                serde_json::json!({"target": target, "backlinks": graph.backlinks(&target)})
            }
            "deps" => {
                if let Some(depth) = traversal {
                    match extra::dependents(graph, &target, true, depth) {
                        Ok(data) => data,
                        Err(error) => {
                            eprintln!("error: {error}");
                            return ExitCode::from(1);
                        }
                    }
                } else {
                    let mut dependents = std::collections::BTreeMap::new();
                    for reference in graph.backlinks(&target) {
                        if graph
                            .nodes
                            .iter()
                            .any(|node| node.kind == "concept" && node.path == reference.source)
                        {
                            dependents
                                .entry(reference.source.clone())
                                .or_insert_with(Vec::new)
                                .push(reference);
                        }
                    }
                    serde_json::json!({"target":target,"dependents":dependents})
                }
            }
            "read" => {
                let node = graph
                    .nodes
                    .iter()
                    .find(|node| node.path == target && node.kind == "concept");
                let Some(node) = node else {
                    eprintln!("error: concept not found: {argument}");
                    return ExitCode::from(1);
                };
                let raw = match &view {
                    SelectedView::Standalone(_) => {
                        std::fs::read_to_string(graph.root.join(&target))
                    }
                    SelectedView::Lore(lore_view) => {
                        lore_view.canonical_target(&target).and_then(|path| {
                            lore_view.documents.get(&path).cloned().ok_or_else(|| {
                                io::Error::new(io::ErrorKind::NotFound, "document unavailable")
                            })
                        })
                    }
                };
                match raw {
                    Ok(raw) => serde_json::json!({"concept":node,"raw":raw}),
                    Err(error) => {
                        eprintln!("error: {error}");
                        return ExitCode::from(2);
                    }
                }
            }
            _ => unreachable!(),
        }
    } else {
        let degrees = graph.degrees();
        let nodes: Vec<_> = graph
            .nodes
            .iter()
            .filter(|node| {
                if node.kind != "concept" {
                    return false;
                }
                let (incoming, outgoing) = degrees.get(&node.path).copied().unwrap_or_default();
                match argument {
                    "orphans" => incoming == 0 && outgoing == 0,
                    "no-inbound" => incoming == 0,
                    _ => true,
                }
            })
            .collect();
        match argument {
            "types" => {
                serde_json::json!({"facet":argument,"values":nodes.iter().filter_map(|n| n.concept_type.as_ref()).collect::<std::collections::BTreeSet<_>>() })
            }
            "dirs" => {
                serde_json::json!({"facet":argument,"values":nodes.iter().filter_map(|n| Path::new(&n.path).parent()).map(|p| if p.as_os_str().is_empty() { ".".to_owned() } else { p.to_string_lossy().into_owned() }).collect::<std::collections::BTreeSet<_>>() })
            }
            "tags" => {
                let mut tags = std::collections::BTreeSet::new();
                for node in &nodes {
                    match node.metadata.as_ref().and_then(|m| m.get("tags")) {
                        Some(serde_json::Value::String(tag)) => {
                            tags.insert(tag.clone());
                        }
                        Some(serde_json::Value::Array(items)) => {
                            tags.extend(
                                items
                                    .iter()
                                    .filter_map(|tag| tag.as_str().map(str::to_owned)),
                            );
                        }
                        _ => {}
                    }
                }
                serde_json::json!({"facet":argument,"values":tags})
            }
            _ => serde_json::json!({"facet": argument, "concepts": nodes}),
        }
    };
    let output = serde_json::json!({
        "schema": format!("okf.{command}.v1"),
        "command": command,
        "bundles": [graph.root],
        "data": data,
        "findings": graph.findings,
    });
    match serde_json::to_string_pretty(&output) {
        Ok(value) => {
            println!("{value}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(3)
        }
    }
}

struct Selection {
    lore: Option<PathBuf>,
    source_root: Option<PathBuf>,
    all: bool,
    lore_server: Option<String>,
    lore_api_path: Option<String>,
}

fn load_remote_view(
    selection: &Selection,
    bundle: Option<&str>,
) -> Result<remote_view::RemoteView, Box<dyn std::error::Error>> {
    remote_view::RemoteView::load(
        selection.lore.as_deref().ok_or("--lore is required")?,
        bundle.ok_or("select one canonical projected root")?,
        selection
            .lore_server
            .as_deref()
            .ok_or("--lore-server is required")?,
        selection.lore_api_path.as_deref().unwrap_or("api"),
    )
}

fn emit_remote(
    view: &remote_view::RemoteView,
    command: &str,
    data: serde_json::Value,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut output = LoreOutputBuffer(Vec::new());
    serde_json::to_writer_pretty(
        &mut output,
        &serde_json::json!({"schema":format!("okf.{command}.v1"), "command":command, "bundles":[view.graph.root], "data":data, "findings":view.graph.findings, "snapshot":view.snapshot_id}),
    )?;
    output.write_all(b"\n")?;
    view.verify()?;
    io::stdout().write_all(&output.0)?;
    Ok(())
}

fn standalone_selection(selection: &Selection) -> bool {
    if selection.lore.is_some() || selection.source_root.is_some() || selection.all {
        eprintln!("error: OpenLore selectors are currently supported by graph, stats, and audit");
        false
    } else {
        true
    }
}

enum SelectedView {
    Standalone(Box<store::StandaloneView>),
    Lore(Box<store::LoreView>),
}

impl store::SearchView for SelectedView {
    fn graph(&self) -> &okf_engine::graph::Graph {
        match self {
            Self::Standalone(v) => &v.graph,
            Self::Lore(v) => &v.graph,
        }
    }
    fn bodies(&self) -> &std::collections::BTreeMap<String, String> {
        match self {
            Self::Standalone(v) => &v.bodies,
            Self::Lore(v) => &v.bodies,
        }
    }
    fn refresh(&self) -> &store::RefreshResult {
        match self {
            Self::Standalone(v) => &v.refresh,
            Self::Lore(v) => &v.refresh,
        }
    }
    fn verify_source(&self) -> io::Result<()> {
        match self {
            Self::Standalone(v) => v.verify_source(),
            Self::Lore(v) => v.verify_source(),
        }
    }
}

fn load_lore_selected(
    selection: &Selection,
    bundle: Option<&str>,
) -> Result<store::LoreView, Box<dyn std::error::Error>> {
    let cwd = std::env::current_dir()?;
    let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not set")?);
    let config = okf_engine::config::load(&cwd, &home, None)?;
    load_lore_with_config(selection, bundle, &config)
}

fn load_lore_with_config(
    selection: &Selection,
    bundle: Option<&str>,
    config: &okf_engine::config::EffectiveConfig,
) -> Result<store::LoreView, Box<dyn std::error::Error>> {
    let path = selection.lore.as_ref().ok_or("--lore is required")?;
    if selection.all && bundle.is_some() {
        return Err("--all cannot be combined with a bundle".into());
    }
    let visible = config
        .settings
        .lore
        .visible_docsets
        .clone()
        .map(|sets| sets.into_iter().collect());
    let source_root = selection.source_root.as_deref().or(config
        .settings
        .lore
        .source_root
        .as_deref());
    let lore = okf_engine::lore::Lore::load_with_git_stores(
        path,
        source_root,
        visible.clone(),
        &config.settings.lore.git_stores,
    )?;
    if bundle.is_none() && !lore.diagnostics.is_empty() {
        return Err(format!(
            "unavailable projected docset {}: select an available root explicitly",
            lore.diagnostics[0].display
        )
        .into());
    }
    let selected = if let Some(bundle) = bundle {
        vec![bundle.to_owned()]
    } else if selection.all {
        Vec::new()
    } else {
        let mounts = lore.visible_mounts().collect::<Vec<_>>();
        if mounts.len() != 1 {
            return Err("select a bundle or pass --all".into());
        }
        vec![mounts[0].display.clone()]
    };
    let selectors = selected.iter().map(String::as_str).collect::<Vec<_>>();
    store::load_lore_view(
        path,
        source_root,
        visible,
        &selectors,
        &config.settings.lore.git_stores,
    )
}

fn load_search_view(
    selection: &Selection,
    bundle: Option<&str>,
) -> Result<SelectedView, Box<dyn std::error::Error>> {
    if selection.lore.is_some() {
        Ok(SelectedView::Lore(Box::new(load_lore_selected(
            selection, bundle,
        )?)))
    } else {
        if selection.all || selection.source_root.is_some() {
            return Err("--all and --source-root require --lore".into());
        }
        Ok(SelectedView::Standalone(Box::new(
            store::load_standalone_view(&resolve_standalone(bundle)?)?,
        )))
    }
}

fn load_graph(
    selection: &Selection,
    bundle: Option<&str>,
) -> Result<okf_engine::graph::Graph, Box<dyn std::error::Error>> {
    if selection.lore.is_some() {
        Ok(load_lore_selected(selection, bundle)?.graph)
    } else {
        if selection.all || selection.source_root.is_some() {
            return Err("--all and --source-root require --lore".into());
        }
        Ok(okf_engine::graph::Graph::load(&resolve_standalone(
            bundle,
        )?)?)
    }
}

fn resolve_standalone(bundle: Option<&str>) -> Result<PathBuf, Box<dyn std::error::Error>> {
    if let Some(path) = bundle {
        return Ok(PathBuf::from(path));
    }
    let cwd = std::env::current_dir()?;
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or("HOME is not set")?;
    let config = okf_engine::config::load(&cwd, &home, None)?;
    Ok(PathBuf::from(
        config
            .settings
            .context
            .ok_or("no bundle context is configured")?,
    ))
}

fn graph_command(
    selection: &Selection,
    bundle: Option<&str>,
    command: &str,
    entry: Option<&str>,
) -> ExitCode {
    if selection.lore_server.is_some() {
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let view = load_remote_view(selection, bundle)?;
            emit_remote(&view, "graph", serde_json::to_value(&view.graph)?)
        })();
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("error: {error}");
                ExitCode::from(2)
            }
        };
    }
    if selection.lore.is_none() && (selection.all || selection.source_root.is_some()) {
        eprintln!("error: --all and --source-root require --lore");
        return ExitCode::from(4);
    }
    let loaded = if selection.lore.is_some() {
        load_lore_selected(selection, bundle).map(|view| {
            let result = view.refresh;
            (view.graph, Some(serde_json::json!({"id":result.generation,"cache":result.directory,"changed":result.changed,"parsed_documents":result.parsed_documents})))
        })
    } else if command != "audit" {
        resolve_standalone(bundle).and_then(|path| store::load_standalone(&path).map(|(graph, result)| (graph, Some(serde_json::json!({"id":result.generation,"cache":result.directory,"changed":result.changed,"parsed_documents":result.parsed_documents})))))
    } else {
        load_graph(selection, bundle).map(|graph| (graph, None))
    };
    let (graph, generation) = match loaded {
        Ok(result) => result,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(2);
        }
    };
    let (data, passed) = match command {
        "graph" => (serde_json::to_value(&graph), true),
        "stats" => (serde_json::to_value(&graph.metrics), true),
        "audit" => {
            let entry = entry.unwrap_or("SKILL.md");
            let entry = if selection.lore.is_some() && !entry.starts_with("lore:") {
                let roots: Vec<_> = graph
                    .nodes
                    .iter()
                    .filter(|n| n.path.ends_with(&format!("/{entry}")))
                    .map(|n| n.path.as_str())
                    .collect();
                if roots.len() == 1 {
                    roots[0]
                } else {
                    entry
                }
            } else {
                entry
            };
            let audit = graph.audit(entry);
            let passed = audit.passed;
            (serde_json::to_value(audit), passed)
        }
        _ => unreachable!(),
    };
    let data = match data {
        Ok(data) => data,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(3);
        }
    };
    let output = serde_json::json!({
        "schema": format!("okf.{command}.v1"),
        "command": command,
        "bundles": [graph.root],
        "data": data,
        "findings": graph.findings,
        "generation": generation,
    });
    match serde_json::to_string_pretty(&output) {
        Ok(value) => println!("{value}"),
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(3);
        }
    }
    if passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn show_config() -> Result<(), Box<dyn std::error::Error>> {
    let cwd = std::env::current_dir()?;
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME is not set"))?;
    let config = okf_engine::config::load(&cwd, &home, None)?;
    let output = serde_json::json!({
        "schema": "okf.config.v1",
        "command": "config show",
        "data": {
            "settings": config.settings,
            "workspace": config.workspace,
            "git_root": config.git_root,
            "origins": config.origins,
        },
        "findings": [],
    });
    println!("{}", serde_json::to_string_pretty(&output)?);
    Ok(())
}

fn initialize(root: &Path, layout: Option<&str>) -> io::Result<()> {
    let title = root
        .file_name()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .unwrap_or("Knowledge bundle");
    let title = serde_json::to_string(title)?;
    let mut contents = String::new();
    if layout == Some("catalog") {
        for directory in ["tables", "datasets", "playbooks"] {
            contents.push_str(&format!("- [{directory}](./{directory}/index.md)\n"));
        }
    }
    let index = format!(
        "---\nokf_version: \"0.3\"\ntitle: {title}\n---\n\n# Contents\n\n<!-- okf:contents:start -->\n{contents}<!-- okf:contents:end -->\n"
    );
    let mut files = vec![(root.join("index.md"), index)];
    if layout == Some("catalog") {
        for directory in ["tables", "datasets", "playbooks"] {
            files.push((
                root.join(directory).join("index.md"),
                format!(
                    "# {directory}\n\n<!-- okf:contents:start -->\n<!-- okf:contents:end -->\n"
                ),
            ));
        }
    }

    for (path, expected) in &files {
        match std::fs::read(path) {
            Ok(existing) if existing == expected.as_bytes() => {}
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("{} already exists with different content", path.display()),
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    for (path, contents) in files {
        if path.exists() {
            continue;
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)?;
        file.write_all(contents.as_bytes())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initialization_preserves_unrelated_files_and_is_repeatable() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("catalog");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("README.md"), "Authored content").unwrap();

        initialize(&root, Some("catalog")).unwrap();
        let index = std::fs::read(root.join("index.md")).unwrap();
        initialize(&root, Some("catalog")).unwrap();

        assert_eq!(std::fs::read(root.join("index.md")).unwrap(), index);
        assert_eq!(
            std::fs::read_to_string(root.join("README.md")).unwrap(),
            "Authored content"
        );
        assert!(root.join("tables/index.md").is_file());
    }

    #[test]
    fn conflict_prevents_creation_of_other_planned_files() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::create_dir(root.join("tables")).unwrap();
        std::fs::write(root.join("tables/index.md"), "Authored index").unwrap();

        assert_eq!(
            initialize(root, Some("catalog")).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert!(!root.join("index.md").exists());
        assert_eq!(
            std::fs::read_to_string(root.join("tables/index.md")).unwrap(),
            "Authored index"
        );
    }
}
