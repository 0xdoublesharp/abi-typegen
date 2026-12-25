#![cfg_attr(coverage_nightly, feature(coverage_attribute))]

mod artifacts;
mod fetch;
mod output;

use abi_typegen_codegen::{abi_writer, barrel, generate_target_files};
use abi_typegen_config::{Config, EXPECTED_TARGETS, Target, parse_target, validate_package};
use abi_typegen_core::{parser::parse_artifact, types::ContractIr};
use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(Parser)]
#[command(
    name = "abi-typegen",
    about = "Generate bindings from Solidity ABI artifacts (Foundry, Hardhat)",
    version
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
    /// Path to foundry.toml (default: auto-detect)
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    /// Use Hardhat artifact layout (artifacts/contracts/)
    #[arg(long, global = true)]
    hardhat: bool,
}

#[derive(Subcommand)]
enum Commands {
    /// Generate bindings from compiled artifacts
    Generate {
        /// Path to compiled artifacts (Foundry out/ or Hardhat artifacts/contracts/)
        #[arg(long)]
        artifacts: Option<PathBuf>,
        /// Output directory for generated files
        #[arg(long)]
        out: Option<PathBuf>,
        /// Target name
        #[arg(long)]
        target: Option<String>,
        /// Disable wrapper generation
        #[arg(long)]
        no_wrappers: bool,
        /// Package, namespace, or Unreal module name (default: "contracts")
        #[arg(long)]
        package: Option<String>,
        /// Limit generation to these contract names (repeat or comma-separate)
        #[arg(long, value_delimiter = ',')]
        contracts: Vec<String>,
        /// Exclude contracts matching these patterns (comma-separated globs: "*Test,*Mock,I*")
        #[arg(long)]
        exclude: Option<String>,
        /// Check if output is up to date (exit non-zero if stale)
        #[arg(long)]
        check: bool,
        /// Remove stale generated files not produced by this run
        #[arg(long)]
        clean: bool,
    },
    /// Watch artifact directory for changes and regenerate automatically
    Watch {
        /// Path to compiled artifacts to watch
        #[arg(long)]
        artifacts: Option<PathBuf>,
    },
    /// Show what would change without writing (dry run)
    Diff {
        /// Path to compiled artifacts
        #[arg(long)]
        artifacts: Option<PathBuf>,
        /// Output directory to compare against
        #[arg(long)]
        out: Option<PathBuf>,
        /// Target name
        #[arg(long)]
        target: Option<String>,
        /// Disable wrapper generation
        #[arg(long)]
        no_wrappers: bool,
        /// Package, namespace, or Unreal module name (default: "contracts")
        #[arg(long)]
        package: Option<String>,
        /// Limit generation to these contract names (repeat or comma-separate)
        #[arg(long, value_delimiter = ',')]
        contracts: Vec<String>,
        /// Exclude contracts matching these patterns (comma-separated globs: "*Test,*Mock,I*")
        #[arg(long)]
        exclude: Option<String>,
    },
    /// Dump parsed ABI as JSON (for debugging or piping to other tools)
    Json {
        /// Path to compiled artifacts
        #[arg(long)]
        artifacts: Option<PathBuf>,
        /// Limit generation to these contract names (repeat or comma-separate)
        #[arg(long, value_delimiter = ',')]
        contracts: Vec<String>,
        /// Exclude contracts matching these patterns (comma-separated globs: "*Test,*Mock,I*")
        #[arg(long)]
        exclude: Option<String>,
        /// Pretty-print the output
        #[arg(long)]
        pretty: bool,
    },
    /// Add [abi-typegen] scaffold to foundry.toml
    Init,
    /// Install Forge shell integration (enables `forge typegen` subcommand)
    #[command(name = "forge-install")]
    ForgeInstall {
        /// Shell type: bash, zsh, or fish
        #[arg(long, default_value = "bash", value_parser = ["bash", "zsh", "fish"])]
        shell: String,
    },
    /// Fetch a contract ABI from a block explorer (or a local file) and generate
    /// typed bindings. The ABI is saved as an artifact so subsequent `generate`
    /// or `watch` runs include it.
    Fetch {
        /// Contract address to fetch from a block explorer (0x...).
        /// Required unless --file is provided; mutually exclusive with --file.
        #[arg(conflicts_with = "file")]
        address: Option<String>,
        /// Contract name — used for the artifact path and generated filenames
        #[arg(long)]
        name: String,
        /// Load ABI from a local JSON file instead of fetching from a block
        /// explorer. Accepts a raw ABI array `[...]` or a Foundry/Hardhat
        /// artifact `{"abi": [...]}`. Mutually exclusive with ADDRESS.
        #[arg(long, conflicts_with = "address")]
        file: Option<PathBuf>,
        /// Full Etherscan-compatible API URL (e.g. `https://api.sonicscan.org/api`).
        /// Takes priority over --network.
        #[arg(long)]
        url: Option<String>,
        /// Named network shortcut — see docs for the full list.
        /// All Etherscan-operated chains (mainnet, base, arbitrum, polygon, …)
        /// use the Etherscan V2 unified endpoint; independent chains
        /// (zksync, fantom, cronos, …) use their own explorer APIs.
        #[arg(long, default_value = "mainnet")]
        network: String,
        /// Block explorer API key (or set ETHERSCAN_API_KEY env var)
        #[arg(long, env = "ETHERSCAN_API_KEY", hide_env_values = true)]
        api_key: Option<String>,
        /// Artifacts directory to write into (default: from foundry.toml or "out/")
        #[arg(long)]
        artifacts: Option<PathBuf>,
        /// Limit companion bindings by contract name (the import is always included)
        #[arg(long, value_delimiter = ',')]
        contracts: Vec<String>,
        /// Exclude companion contracts by comma-separated glob patterns
        #[arg(long)]
        exclude: Option<String>,
        /// Overwrite an existing artifact without error
        #[arg(long)]
        force: bool,
    },
}

// Entry point — delegates to run() which is fully tested.
// Excluded from coverage: Cli::parse() reads std::env::args() which can't be
// set from within the test harness.
#[cfg_attr(coverage_nightly, coverage(off))]
fn main() -> Result<()> {
    // Load .env before clap parses so env vars are visible to #[arg(env = "...")]
    dotenvy::dotenv().ok();
    let cli = Cli::parse();
    // Library crates report skipped ABI items through tracing. Keep them on
    // stderr so `json` output stays parseable.
    tracing_subscriber::fmt()
        .with_max_level(tracing_subscriber::filter::LevelFilter::WARN)
        .with_writer(std::io::stderr)
        .with_target(false)
        .with_level(false)
        .without_time()
        .init();
    run(cli)
}

fn run(cli: Cli) -> Result<()> {
    let config_path = cli
        .config
        .as_deref()
        .unwrap_or_else(|| Path::new("foundry.toml"));
    let load = || load_config(config_path, cli.hardhat, cli.config.is_some());

    match cli.command {
        Commands::Generate {
            artifacts,
            out,
            target,
            no_wrappers,
            package,
            contracts,
            exclude,
            check,
            clean,
        } => {
            let mut config = load()?;
            apply_overrides(&mut config, artifacts, out, target, no_wrappers, package)?;
            apply_contracts(&mut config, &contracts)?;
            apply_exclude(&mut config, &exclude);

            if check {
                run_check(&config)?;
            } else {
                run_generate(&config, clean)?;
            }
        }
        Commands::Watch { artifacts } => {
            let mut config = load()?;
            if let Some(a) = artifacts {
                config.artifacts_dir = a;
            }
            run_watch(config)?;
        }
        Commands::Diff {
            artifacts,
            out,
            target,
            no_wrappers,
            package,
            contracts,
            exclude,
        } => {
            let mut config = load()?;
            apply_overrides(&mut config, artifacts, out, target, no_wrappers, package)?;
            apply_contracts(&mut config, &contracts)?;
            apply_exclude(&mut config, &exclude);
            run_diff(&config)?;
        }
        Commands::Json {
            artifacts,
            contracts,
            exclude,
            pretty,
        } => {
            let mut config = load()?;
            if let Some(a) = artifacts {
                config.artifacts_dir = a;
            }
            apply_contracts(&mut config, &contracts)?;
            apply_exclude(&mut config, &exclude);
            run_json(&config, pretty)?;
        }
        Commands::Init => {
            if cli.hardhat {
                anyhow::bail!(
                    "init creates a Foundry TOML section. For Hardhat, configure the typegen plugin in your Hardhat config."
                );
            }
            run_init(config_path)?;
        }
        Commands::ForgeInstall { shell } => {
            run_shell(&shell);
        }
        Commands::Fetch {
            address,
            name,
            url,
            network,
            api_key,
            file,
            artifacts,
            contracts,
            exclude,
            force,
        } => {
            let mut config = load()?;
            apply_contracts(&mut config, &contracts)?;
            apply_exclude(&mut config, &exclude);
            if let Some(a) = artifacts {
                config.artifacts_dir = a;
            }
            let source = FetchSource::resolve(
                address.as_deref(),
                file.as_deref(),
                &network,
                url.as_deref(),
                api_key,
            )?;
            run_fetch(source, &name, &config, force)?;
        }
    }

    Ok(())
}

/// Resolved ABI source for a `fetch` invocation.
enum FetchSource<'a> {
    Network {
        address: &'a str,
        api_url: &'a str,
        api_key: Option<String>,
    },
    File(&'a Path),
}

impl<'a> FetchSource<'a> {
    fn resolve(
        address: Option<&'a str>,
        file: Option<&'a Path>,
        network: &'a str,
        explicit_url: Option<&'a str>,
        api_key: Option<String>,
    ) -> Result<Self> {
        if let Some(path) = file {
            return Ok(FetchSource::File(path));
        }
        let address = address.context("an ADDRESS or --file is required")?;
        let api_url = fetch::resolve_api_url(network, explicit_url)?;
        // A copied .env template often leaves the key blank. Explorers can
        // reject an empty key where they would accept an anonymous request.
        let effective_key = api_key
            .or_else(|| std::env::var("ETHERSCAN_API_KEY").ok())
            .filter(|key| !key.trim().is_empty());
        Ok(FetchSource::Network {
            address,
            api_url,
            api_key: effective_key,
        })
    }
}

fn validate_contract_name(name: &str) -> Result<()> {
    let mut chars = name.bytes();
    if !chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, b'_' | b'$'))
        || !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'$'))
    {
        anyhow::bail!("invalid contract name '{name}': expected a Solidity identifier");
    }
    Ok(())
}

fn run_fetch(source: FetchSource<'_>, name: &str, config: &Config, force: bool) -> Result<()> {
    validate_contract_name(name)?;
    let dest = fetch::artifact_path(&config.artifacts_dir, name);
    let parent = dest.parent().context("artifact path has no parent")?;
    output::reject_symlink(parent)?;
    output::reject_symlink(&dest)?;
    if dest.exists() && !force {
        anyhow::bail!(
            "artifact already exists: {} — use --force to overwrite",
            dest.display()
        );
    }

    let abi = match source {
        FetchSource::File(path) => fetch::load_abi_from_file(path)?,
        FetchSource::Network {
            address,
            api_url,
            api_key,
        } => fetch::fetch_abi(api_url, address, api_key.as_deref())?,
    };

    let json = fetch::build_artifact_json(abi)?;
    let ir = parse_artifact(name, &json).context("fetched ABI is invalid")?;

    // Rebuild shared indexes for the project, including this explicit import.
    // Validate the combined selection before replacing even a forced artifact.
    let mut selection = config.contracts.clone();
    if !selection.is_empty() && !selection.iter().any(|n| n == name) {
        selection.push(name.to_owned());
    }
    let mut artifacts = if config.artifacts_dir.try_exists()? {
        discover_artifacts(&config.artifacts_dir, &selection)?
    } else {
        Vec::new()
    };
    artifacts.retain(|(other, path)| {
        path != &dest && (other == name || !artifact_excluded(other, path, &config.exclude))
    });
    artifacts.push((name.to_owned(), dest.clone()));
    artifacts.sort();
    resolve_artifacts(&mut artifacts, Some(name), false)?;
    let (files, count) = render_artifacts(config, &artifacts, Some(ir))?;
    let changes = output::changes(&config.out_dir, &files, true)?;
    output::write_file(&dest, &json, force)?;
    println!("abi-typegen: fetched {} → {}", name, dest.display());
    write_generation(config, &files, changes, &[], count)
}

fn multi_target_out_dir(base_out_dir: &Path, target: &Target) -> PathBuf {
    base_out_dir.join(target_dir_name(target))
}

/// A relative output prefix and a config for each distinct target.
fn target_configs(config: &Config) -> Vec<(String, Config)> {
    if config.targets.len() <= 1 {
        return vec![(String::new(), config.clone())];
    }
    let mut seen = HashSet::new();
    config
        .targets
        .iter()
        .filter_map(|target| {
            let directory = target_dir_name(target);
            if !seen.insert(directory) {
                return None;
            }
            let mut target_config = config.clone();
            target_config.targets = vec![target.clone()];
            target_config.out_dir = multi_target_out_dir(&config.out_dir, target);
            Some((format!("{directory}/"), target_config))
        })
        .collect()
}

fn target_dir_name(target: &Target) -> &'static str {
    match target {
        Target::Viem => "viem",
        Target::Zod => "zod",
        Target::Wagmi => "wagmi",
        Target::Ethers => "ethers",
        Target::Ethers5 => "ethers5",
        Target::Web3js => "web3js",
        Target::Python => "python",
        Target::Go => "go",
        Target::Godot => "godot",
        Target::Unreal => "unreal",
        Target::Rust => "rust",
        Target::Swift => "swift",
        Target::CSharp => "csharp",
        Target::FSharp => "fsharp",
        Target::OCaml => "ocaml",
        Target::Q => "q",
        Target::Kotlin => "kotlin",
        Target::Solidity => "solidity",
        Target::Java => "java",
        Target::Dart => "dart",
        Target::Php => "php",
        Target::Cobol => "cobol",
        Target::Ruby => "ruby",
        Target::Elixir => "elixir",
        Target::Shell => "shell",
        Target::C => "c",
        Target::Cpp => "cpp",
        Target::Yaml => "yaml",
    }
}

const GENERATED_TARGET_DIRS: &[&str] = &[
    "viem", "zod", "wagmi", "ethers", "ethers5", "web3js", "python", "go", "rust", "swift",
    "csharp", "fsharp", "ocaml", "q", "kotlin", "solidity", "java", "dart", "php", "cobol", "ruby",
    "elixir", "godot", "unreal", "shell", "c", "cpp", "yaml",
];

/// Hardhat changes the artifact layout. Read TOML only when explicitly
/// configured in that mode, and never interpret a JS or TS file as TOML.
fn load_config(path: &Path, hardhat: bool, explicit: bool) -> Result<Config> {
    let mut config = if explicit || (!hardhat && path.try_exists()?) {
        Config::from_file(path)?
    } else {
        Config::from_toml_str("").expect("empty config always parses")
    };
    if hardhat {
        config.artifacts_dir = PathBuf::from("artifacts/contracts");
    }
    Ok(config)
}

fn apply_overrides(
    config: &mut Config,
    artifacts: Option<PathBuf>,
    out: Option<PathBuf>,
    target: Option<String>,
    no_wrappers: bool,
    package: Option<String>,
) -> Result<()> {
    if let Some(a) = artifacts {
        config.artifacts_dir = a;
    }
    if let Some(o) = out {
        config.out_dir = o;
    }
    if let Some(t) = target {
        let mut targets = Vec::new();
        for part in t.split(',') {
            let trimmed = part.trim();
            let parsed = parse_target(trimmed).ok_or_else(|| {
                anyhow::anyhow!(
                    "unknown target '{}', expected {}",
                    trimmed,
                    EXPECTED_TARGETS
                )
            })?;
            if !targets.contains(&parsed) {
                targets.push(parsed);
            }
        }
        config.targets = targets;
    }
    if no_wrappers {
        config.wrappers = false;
    }
    if let Some(package) = package {
        config.package = package;
    }
    // A CLI target or package can invalidate a package the config file accepted.
    validate_package(&config.package, &config.targets)?;
    Ok(())
}

/// Merges CLI `--exclude` patterns into `config.exclude`.
fn apply_exclude(config: &mut Config, exclude: &Option<String>) {
    if let Some(patterns) = exclude {
        for p in patterns.split(',') {
            let trimmed = p.trim().to_string();
            if !trimmed.is_empty() {
                config.exclude.push(trimmed);
            }
        }
    }
}

/// Replaces configured contracts with the CLI-provided contract list.
fn apply_contracts(config: &mut Config, contracts: &[String]) -> Result<()> {
    if !contracts.is_empty() {
        config.contracts = contracts
            .iter()
            .map(|name| {
                let name = name.trim();
                if name.is_empty() {
                    anyhow::bail!("--contracts requires non-empty contract names");
                }
                Ok(name.to_owned())
            })
            .collect::<Result<_>>()?;
    }
    Ok(())
}

/// Simple glob matching: `*` matches zero or more characters, `?` matches
/// exactly one character. Supports patterns like `*Test`, `I*`, `*Mock*`.
fn matches_glob(name: &str, pattern: &str) -> bool {
    let name = name.as_bytes();
    let pattern = pattern.as_bytes();
    let (mut ni, mut pi) = (0, 0);
    let mut star = None;
    let mut retry = 0;
    while ni < name.len() {
        if pi < pattern.len() && pattern[pi] == b'*' {
            star = Some(pi);
            pi += 1;
            retry = ni;
        } else if pi < pattern.len() && (pattern[pi] == b'?' || pattern[pi] == name[ni]) {
            ni += 1;
            pi += 1;
        } else if let Some(previous_star) = star {
            // Extend only the latest star instead of exploring every partition.
            retry += 1;
            ni = retry;
            pi = previous_star + 1;
        } else {
            return false;
        }
    }
    pattern[pi..].iter().all(|byte| *byte == b'*')
}

/// Returns true if a contract name matches any of the exclude patterns.
fn is_excluded(name: &str, exclude: &[String]) -> bool {
    exclude.iter().any(|pattern| matches_glob(name, pattern))
}

/// Generated file extensions to consider when cleaning stale files.
const GENERATED_EXTENSIONS: &[&str] = &[
    ".abi.ts",
    ".zod.ts",
    ".viem.ts",
    ".ethers.ts",
    ".ethers5.ts",
    ".web3.ts",
    ".wagmi.ts",
    ".py",
    ".go",
    ".rs",
    ".swift",
    ".cs",
    ".fs",
    ".ml",
    ".q",
    ".ocaml.c",
    ".kt",
    ".sol",
    ".java",
    ".dart",
    ".php",
    ".cob",
    ".rb",
    ".gd",
    ".ex",
    ".sh",
    ".cobol.c",
    ".h",
    ".hpp",
    ".cpp",
    ".yaml",
];

/// Checks if a filename looks like a generated file (matches known patterns).
fn is_generated_filename(filename: &str) -> bool {
    if filename == "index.ts" || filename == "abi_typegen_q.c" {
        return true;
    }
    GENERATED_EXTENSIONS
        .iter()
        .any(|ext| filename.ends_with(ext))
}

fn artifact_excluded(name: &str, path: &Path, exclude: &[String]) -> bool {
    is_excluded(name, exclude)
        || path
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|stem| stem != name && is_excluded(stem, exclude))
}

fn filter_excluded_artifacts(
    artifacts: Vec<(String, PathBuf)>,
    exclude: &[String],
) -> Vec<(String, PathBuf)> {
    if exclude.is_empty() {
        return artifacts;
    }

    artifacts
        .into_iter()
        .filter(|(name, path)| !artifact_excluded(name, path, exclude))
        .collect()
}

fn selected_artifacts(config: &Config) -> Result<Vec<(String, PathBuf)>> {
    select_for_generation(config, false)
}

fn select_for_generation(config: &Config, clean: bool) -> Result<Vec<(String, PathBuf)>> {
    let artifacts = discover_artifacts(&config.artifacts_dir, &config.contracts)?;
    let mut artifacts = filter_excluded_artifacts(artifacts, &config.exclude);
    resolve_artifacts(&mut artifacts, None, clean)?;
    for contract in &config.contracts {
        if !is_excluded(contract, &config.exclude)
            && artifacts
                .binary_search_by(|(name, _)| name.cmp(contract))
                .is_err()
        {
            anyhow::bail!(
                "contract '{contract}' was not found in '{}'",
                config.artifacts_dir.display()
            );
        }
    }
    Ok(artifacts)
}

// Never pick an arbitrary ABI when several compiler versions or profiles
// produced the same name. A plain artifact next to them is authoritative.
fn resolve_artifacts(
    artifacts: &mut Vec<(String, PathBuf)>,
    import: Option<&str>,
    clean: bool,
) -> Result<()> {
    let mut skip = HashSet::new();
    for group in artifacts.chunk_by(|a, b| a.0 == b.0) {
        let (name, path) = &group[0];
        let companion = import.is_some_and(|import| import != name);
        if let Err(error) = validate_contract_name(name) {
            if !companion {
                return Err(error)
                    .with_context(|| format!("invalid artifact name in '{}'", path.display()));
            }
            eprintln!("abi-typegen: skipping '{}': {error}", path.display());
            skip.extend(group.iter().map(|(_, p)| p.clone()));
            continue;
        }
        if group.len() == 1 {
            continue;
        }
        if import != Some(name) && group.iter().all(|(_, p)| p.parent() == path.parent()) {
            if let Some((_, plain)) = group
                .iter()
                .find(|(_, p)| p.file_stem() == Some(name.as_ref()))
            {
                skip.extend(
                    group
                        .iter()
                        .filter(|(_, p)| p != plain)
                        .map(|(_, p)| p.clone()),
                );
                continue;
            }
            let reason = format!(
                "multiple compiler versions or profiles of '{name}' in '{}'; use --exclude to leave one",
                path.parent().unwrap_or(Path::new(".")).display()
            );
            if clean {
                anyhow::bail!("cannot clean: {reason}");
            }
            eprintln!("abi-typegen: skipping {reason}");
        } else if companion {
            eprintln!(
                "abi-typegen: skipping duplicate contract '{name}' in '{}' and '{}'",
                path.display(),
                group[1].1.display()
            );
        } else {
            anyhow::bail!(
                "duplicate contract name '{}' in '{}' and '{}'",
                name,
                path.display(),
                group[1].1.display()
            );
        }
        skip.extend(group.iter().map(|(_, p)| p.clone()));
    }
    if !skip.is_empty() {
        artifacts.retain(|(_, path)| !skip.contains(path));
    }
    Ok(())
}

fn run_generate(config: &Config, clean: bool) -> Result<()> {
    if !config.artifacts_dir.exists() {
        anyhow::bail!(
            "Artifact directory '{}' does not exist. Compile contracts first or pass --artifacts.",
            config.artifacts_dir.display()
        );
    }

    let artifacts = select_for_generation(config, clean)?;
    // Read and parse each artifact once, and render every target before writing.
    let (files, count) = render_artifacts(config, &artifacts, None)?;
    let changes = output::changes(&config.out_dir, &files, true)?;
    let stale = if clean {
        output::stale_files(&config.out_dir, &files)?
    } else {
        Vec::new()
    };
    write_generation(config, &files, changes, &stale, count)
}

fn write_generation(
    config: &Config,
    files: &output::Files,
    changes: Vec<(output::Change, &str)>,
    stale: &[String],
    count: usize,
) -> Result<()> {
    for (change, name) in changes {
        change.write(&config.out_dir.join(name), &files[name])?;
    }
    output::clean(&config.out_dir, stale)?;

    println!(
        "abi-typegen: generated {} contract(s) → {}",
        count,
        config.out_dir.display()
    );

    Ok(())
}

/// Renders one selection and rejects filenames shared by different contracts.
fn render_artifacts(
    config: &Config,
    artifacts: &[(String, PathBuf)],
    fetched: Option<ContractIr>,
) -> Result<(output::Files, usize)> {
    let mut files = output::Files::new();
    let mut owners = std::collections::HashMap::new();
    let mut namespace_owners = std::collections::HashMap::new();
    let mut contract_names = Vec::new();
    let outputs = target_configs(config);
    artifacts::visit(artifacts, fetched, |name, ir| {
        let mut abi = None;
        for (prefix, target_config) in &outputs {
            if *target_config.target() == Target::Elixir && target_config.wrappers {
                let collisions = abi_typegen_codegen::elixir::unsupported_sdk_collisions(&ir);
                if !collisions.is_empty() {
                    anyhow::bail!(
                        "Elixir binding for contract '{}': {}",
                        name,
                        collisions.join("; ")
                    );
                }
            }
            let namespace = match target_config.target() {
                Target::Elixir => Some(abi_typegen_codegen::elixir::namespace_name(name)),
                Target::Godot => Some(abi_typegen_codegen::godot::namespace_name(name)),
                Target::Unreal => Some(abi_typegen_codegen::unreal::contract_name(name)),
                Target::Shell => Some(abi_typegen_codegen::shell::namespace_name(name)),
                Target::Cobol => Some(abi_typegen_codegen::cobol::namespace_name(name)),
                Target::Swift => Some(abi_typegen_codegen::swift::namespace_name(name)),
                Target::Kotlin => Some(abi_typegen_codegen::kotlin::namespace_name(name)),
                Target::Dart => Some(abi_typegen_codegen::dart::namespace_name(name)),
                Target::Java => Some(abi_typegen_codegen::java::namespace_name(name)),
                Target::FSharp => Some(abi_typegen_codegen::fsharp::namespace_name(name)),
                Target::OCaml => Some(abi_typegen_codegen::ocaml::namespace_name(name)),
                Target::Q => Some(abi_typegen_codegen::q::namespace_name(name)),
                Target::C | Target::Cpp => Some(abi_typegen_codegen::c::namespace_name(name)),
                _ => None,
            };
            let namespaces = if *target_config.target() == Target::Php {
                abi_typegen_codegen::php::declared_class_names(&ir, target_config.wrappers)
                    .into_iter()
                    .map(|name| name.to_ascii_lowercase())
                    .collect()
            } else if *target_config.target() == Target::Shell {
                abi_typegen_codegen::shell::declared_names(&ir, target_config.wrappers)
            } else if *target_config.target() == Target::Elixir {
                abi_typegen_codegen::elixir::declared_module_names(&ir, target_config.wrappers)
            } else if *target_config.target() == Target::Ruby {
                abi_typegen_codegen::ruby::declared_constant_names(&ir, target_config.wrappers)
            } else if *target_config.target() == Target::Cobol {
                namespace
                    .into_iter()
                    .chain(
                        abi_typegen_codegen::cobol::declared_program_names(
                            &ir,
                            target_config.wrappers,
                        )
                        .into_iter()
                        .map(|name| format!("program:{name}")),
                    )
                    .collect::<Vec<_>>()
            } else if *target_config.target() == Target::Unreal {
                abi_typegen_codegen::unreal::declared_symbol_names(&ir, target_config.wrappers)
            } else {
                namespace.into_iter().collect::<Vec<_>>()
            };
            for namespace in namespaces {
                let key = if *target_config.target() == Target::Unreal {
                    namespace.to_ascii_lowercase()
                } else {
                    namespace.clone()
                };
                if let Some(previous) = namespace_owners.insert((prefix, key), name) {
                    anyhow::bail!(
                        "contracts '{}' and '{}' both generate namespace '{}'",
                        previous,
                        name,
                        namespace
                    );
                }
            }
            let shared_abi = target_config.target().emits_typescript_abi().then(|| {
                let content = abi.get_or_insert_with(|| Rc::new(abi_writer::render_abi_file(&ir)));
                (format!("{name}.abi.ts"), Rc::clone(content))
            });
            let generated = generate_target_files(&ir, target_config);
            for (filename, content) in generated
                .into_iter()
                .map(|(name, text)| (name, Rc::new(text)))
                .chain(shared_abi)
            {
                let filename = format!("{prefix}{filename}");
                if let Some(previous) = owners.insert(filename.to_ascii_lowercase(), name) {
                    anyhow::bail!(
                        "contracts '{}' and '{}' both generate '{}'",
                        previous,
                        name,
                        filename
                    );
                }
                files.insert(filename, content);
            }
        }
        contract_names.push(name.to_owned());
        Ok(())
    })?;
    for (prefix, target_config) in &outputs {
        if contract_names.is_empty() {
            continue;
        }
        if target_config.target().emits_barrel() {
            files.insert(
                format!("{prefix}index.ts"),
                barrel::render_barrel(&contract_names, target_config).into(),
            );
        }
        if matches!(
            target_config.target(),
            Target::C | Target::Cpp | Target::Cobol | Target::Unreal
        ) || (target_config.wrappers
            && matches!(target_config.target(), Target::OCaml | Target::Q))
        {
            let filename = format!("{prefix}abi_typegen.h");
            if files.contains_key(&filename) {
                anyhow::bail!(
                    "contract output collides with reserved runtime header '{}'",
                    filename
                );
            }
            files.insert(
                filename,
                abi_typegen_codegen::c::RUNTIME_HEADER.to_string().into(),
            );
        }
        if *target_config.target() == Target::Q && target_config.wrappers {
            files.insert(
                format!("{prefix}abi_typegen_q.c"),
                abi_typegen_codegen::q::RUNTIME_BRIDGE.to_string().into(),
            );
        }
        if *target_config.target() == Target::Rust {
            files.insert(
                format!("{prefix}mod.rs"),
                abi_typegen_codegen::rust::render_mod_file(&contract_names).into(),
            );
        }
    }
    Ok((files, contract_names.len()))
}

/// Compares generated content in memory against existing output.
/// Returns an error if any generated file differs, is missing, or is stale.
fn run_check(config: &Config) -> Result<()> {
    let artifacts = selected_artifacts(config)?;
    let stale = collect_diff_entries(config, &artifacts)?;
    if stale.is_empty() {
        println!("abi-typegen: output is up to date");
        Ok(())
    } else {
        for entry in &stale {
            eprintln!("abi-typegen: stale: {}", entry);
        }
        anyhow::bail!("output is not up to date ({} file(s) stale)", stale.len())
    }
}

/// Discovers contract JSON files inside Foundry or Hardhat `.sol` directories.
fn discover_artifacts(artifacts_dir: &Path, filter: &[String]) -> Result<Vec<(String, PathBuf)>> {
    let mut results = Vec::new();

    let filter = filter.iter().map(String::as_str).collect();
    discover_artifacts_in_dir(artifacts_dir, &filter, &mut results)?;

    results.sort();
    Ok(results)
}

fn discover_artifacts_in_dir(
    artifacts_dir: &Path,
    filter: &HashSet<&str>,
    results: &mut Vec<(String, PathBuf)>,
) -> Result<()> {
    let entries = std::fs::read_dir(artifacts_dir)
        .with_context(|| format!("cannot read directory '{}'", artifacts_dir.display()))?;

    for entry in entries {
        let entry = entry
            .with_context(|| format!("error reading entry in '{}'", artifacts_dir.display()))?;
        // A linked artifact root is valid, but descending through links
        // inside it can loop back into a parent or another project.
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let path = entry.path();
        let Some(dir_name) = path.file_name().and_then(|f| f.to_str()) else {
            continue;
        };
        if !dir_name.ends_with(".sol") {
            discover_artifacts_in_dir(&path, filter, results)?;
            continue;
        }
        for artifact in std::fs::read_dir(&path)? {
            let artifact = artifact?;
            if !artifact.file_type()?.is_file() {
                continue;
            }
            let artifact_path = artifact.path();
            let Some(filename) = artifact_path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let Some(contract_name) = filename.strip_suffix(".json") else {
                continue;
            };
            if contract_name.is_empty()
                || SIDE_FILE_SUFFIXES
                    .iter()
                    .any(|suffix| contract_name.ends_with(suffix))
            {
                continue;
            }
            let contract_name = artifact_contract_name(contract_name);
            if filter.is_empty() || filter.contains(contract_name) {
                results.push((contract_name.to_string(), artifact_path));
            }
        }
    }

    Ok(())
}

// JSON files written beside an artifact: Hardhat's debug pointer and Foundry's
// `extra_output_files`.
const SIDE_FILE_SUFFIXES: &[&str] = &[".dbg", ".abi", ".metadata", ".legacyAssembly"];

// Foundry names an artifact `Name[.<version>][.<profile>].json` when a contract
// is compiled more than once. Only recognize exactly three numeric version
// components and simple profile names so other invalid names remain errors.
fn artifact_contract_name(stem: &str) -> &str {
    let Some((name, variant)) = stem.split_once('.') else {
        return stem;
    };
    let numeric = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    let profile = |part: &str| {
        !part.is_empty()
            && !numeric(part)
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    };
    let parts: Vec<_> = variant.split('.').collect();
    let recognized = match parts.as_slice() {
        [only] => profile(only),
        [version @ .., last] if version.len() == 3 => {
            version.iter().all(|part| numeric(part)) && profile(last)
        }
        version => version.len() == 3 && version.iter().all(|part| numeric(part)),
    };
    if recognized { name } else { stem }
}

// Excluded from coverage: creates a blocking OS file watcher that can't be
// cleanly terminated in tests. The core logic is in watch_loop() which is tested.
#[cfg_attr(coverage_nightly, coverage(off))]
fn run_watch(config: Config) -> Result<()> {
    use notify::{Config as NotifyConfig, RecommendedWatcher, RecursiveMode, Watcher};
    use std::sync::mpsc::channel;

    println!(
        "abi-typegen: watching '{}' for changes (Ctrl-C to stop)",
        config.artifacts_dir.display()
    );

    let (tx, rx) = channel();
    let mut watcher = RecommendedWatcher::new(
        move |event| {
            let _ = tx.send(event);
        },
        NotifyConfig::default().with_poll_interval(std::time::Duration::from_millis(200)),
    )?;
    watcher.watch(config.artifacts_dir.as_ref(), RecursiveMode::Recursive)?;

    if let Err(e) = run_generate(&config, false) {
        eprintln!("abi-typegen: initial generate failed — {e:#}");
    }
    watch_loop(&config, &rx);
    Ok(())
}

/// Blocking event loop: waits for filesystem events and regenerates.
/// Returns when the channel is disconnected (all senders dropped).
fn watch_loop(config: &Config, rx: &std::sync::mpsc::Receiver<notify::Result<notify::Event>>) {
    debounce_changes(rx, || {
        println!("abi-typegen: change detected — regenerating...");
        if let Err(e) = run_generate(config, false) {
            eprintln!("abi-typegen: generate error — {e:#}");
        }
    });
}

fn debounce_changes(
    rx: &std::sync::mpsc::Receiver<notify::Result<notify::Event>>,
    mut generate: impl FnMut(),
) {
    use notify::event::{AccessKind, AccessMode, EventKind};
    use std::sync::mpsc::RecvTimeoutError;
    use std::time::{Duration, Instant};
    const DEBOUNCE: Duration = Duration::from_millis(200);
    let mut deadline: Option<Instant> = None;
    loop {
        let event = match deadline {
            Some(until) if Instant::now() >= until => Err(RecvTimeoutError::Timeout),
            Some(until) => rx.recv_timeout(until.saturating_duration_since(Instant::now())),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match event {
            Ok(Ok(event)) => {
                // Opening and reading the artifacts during generation can itself
                // generate access events. A close after writing is a real change.
                if let EventKind::Access(kind) = event.kind
                    && kind != AccessKind::Close(AccessMode::Write)
                    && !event.need_rescan()
                {
                    continue;
                }
                deadline = Some(Instant::now() + DEBOUNCE);
            }
            Ok(Err(error)) => eprintln!("abi-typegen: watch error — {error}"),
            Err(RecvTimeoutError::Timeout) => {
                generate();
                deadline = None;
            }
            Err(RecvTimeoutError::Disconnected) => {
                if deadline.is_some() {
                    generate();
                }
                break;
            }
        }
    }
}

fn run_init(config_path: &Path) -> Result<()> {
    const SCAFFOLD: &str = r#"
[abi-typegen]
out = "src/generated"
target = "viem"
wrappers = true
contracts = []
"#;

    // A project may deliberately link its shared Foundry configuration.
    // Stage the update beside the target and preserve the link itself.
    let resolved = config_path
        .is_symlink()
        .then(|| {
            config_path.canonicalize().with_context(|| {
                format!(
                    "cannot resolve configuration symlink '{}'",
                    config_path.display()
                )
            })
        })
        .transpose()?;
    let config_path = resolved.as_deref().unwrap_or(config_path);
    if config_path.try_exists()? {
        let content = std::fs::read_to_string(config_path)?;
        let document: toml::Table = toml::from_str(&content)
            .with_context(|| format!("cannot parse '{}'", config_path.display()))?;
        if document.contains_key("abi-typegen") {
            println!(
                "abi-typegen: [abi-typegen] section already exists in {}",
                config_path.display()
            );
            return Ok(());
        }
        let mut new_content = content;
        new_content.push_str(SCAFFOLD);
        output::write_file(config_path, &new_content, true)?;
    } else {
        output::write_file(config_path, SCAFFOLD.trim_start(), false)?;
    }

    println!(
        "abi-typegen: added [abi-typegen] config to {}",
        config_path.display()
    );
    println!("  → Run `abi-typegen forge-install` for shell integration instructions.");
    Ok(())
}

fn run_shell(shell: &str) {
    match shell {
        "fish" => {
            println!(
                r#"# Add to ~/.config/fish/config.fish
# Enables `forge typegen` as a Forge subcommand

function forge
    if test "$argv[1]" = "typegen"
        abi-typegen $argv[2..]
    else
        command forge $argv
    end
end"#
            );
        }
        _ => {
            // bash and zsh use the same syntax
            println!(
                r#"# Add to ~/.bashrc or ~/.zshrc
# Enables `forge typegen` as a Forge subcommand

forge() {{
  if [ "$1" = "typegen" ]; then
    shift
    abi-typegen "$@"
  else
    command forge "$@"
  fi
}}"#
            );
        }
    }
}

fn run_diff(config: &Config) -> Result<()> {
    if !config.artifacts_dir.exists() {
        anyhow::bail!(
            "Artifact directory '{}' does not exist.",
            config.artifacts_dir.display()
        );
    }
    let artifacts = selected_artifacts(config)?;
    let diffs = collect_diff_entries(config, &artifacts)?;
    if diffs.is_empty() {
        println!("abi-typegen: output is up to date");
    } else {
        for diff in &diffs {
            println!("{}", diff);
        }
        std::process::exit(1);
    }
    Ok(())
}

fn collect_diff_entries(config: &Config, artifacts: &[(String, PathBuf)]) -> Result<Vec<String>> {
    let (files, _) = render_artifacts(config, artifacts, None)?;
    let mut diffs: Vec<_> = output::changes(&config.out_dir, &files, false)?
        .into_iter()
        .map(|(change, name)| format!("{} {name}", change.status()))
        .collect();
    diffs.extend(
        output::stale_files(&config.out_dir, &files)?
            .into_iter()
            .map(|name| format!("D {name}")),
    );
    diffs.sort();
    Ok(diffs)
}

fn run_json(config: &Config, pretty: bool) -> Result<()> {
    if !config.artifacts_dir.exists() {
        anyhow::bail!(
            "Artifact directory '{}' does not exist.",
            config.artifacts_dir.display()
        );
    }
    println!("{}", json_output(config, pretty)?);
    Ok(())
}

fn json_output(config: &Config, pretty: bool) -> Result<String> {
    // Buffer the final bytes so a late parse error never prints partial JSON.
    // Each contract's decoded ABI can be dropped as soon as it is serialized.
    let mut bytes = Vec::new();
    if pretty {
        serialize_summaries(config, &mut serde_json::Serializer::pretty(&mut bytes))?;
    } else {
        serialize_summaries(config, &mut serde_json::Serializer::new(&mut bytes))?;
    }
    Ok(String::from_utf8(bytes)?)
}

fn serialize_summaries(
    config: &Config,
    serializer: impl serde::Serializer<Ok = (), Error = serde_json::Error>,
) -> Result<()> {
    use serde::ser::SerializeSeq;
    let artifacts = selected_artifacts(config)?;
    let mut list = serializer.serialize_seq(Some(artifacts.len()))?;
    artifacts::visit(&artifacts, None, |_, ir| {
        let mut summary = serde_json::json!({
            "name": ir.name,
            "functions": ir.functions.len(), "events": ir.events.len(),
            "errors": ir.errors.len(), "has_constructor": ir.constructor.is_some(),
            "has_fallback": ir.has_fallback, "has_receive": ir.has_receive,
        });
        summary["abi"] = ir.raw_abi;
        list.serialize_element(&summary)?;
        Ok(())
    })?;
    list.end()?;
    Ok(())
}

#[cfg(test)]
mod tests;
