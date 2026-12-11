use std::{
    collections::{HashMap, HashSet},
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, bail};
use bon::Builder;
use sha2::{Digest, Sha256};
use tokio::sync::RwLock;

use crate::{
    PkgCommand,
    init_logging,
    lua::{
        eval_config,
        plugin::{LuaPluginSpec, RemotePluginSpec},
    },
    paths::Paths,
    pkg::{git::Git, lockfile::LockfileEntry},
};

mod git;
mod lockfile;
mod manifest;
pub use lockfile::Lockfile;
pub use manifest::Manifest;

pub async fn run_pkg(command: PkgCommand) -> Result<()> {
    let log_to_stderr = match command {
        PkgCommand::Upgrade | PkgCommand::Clean => true,
        PkgCommand::List { verbose } => verbose,
    };

    let _log_guards = init_logging("info", log_to_stderr)?;
    let (_, _, plugins_spec) = eval_config(None).await?;
    let specs = remote_specs(&plugins_spec).await;

    match command {
        PkgCommand::Upgrade => {
            let mut lockfile = Lockfile::read_or_default().await?;
            run_upgrade(specs, &mut lockfile).await?;
            lockfile.write().await?;
            Ok(())
        }
        PkgCommand::Clean => {
            let in_spec: HashSet<String> =
                specs.iter().map(|spec| url_to_dir_name(&spec.url)).collect();

            let mut lockfile = Lockfile::read_or_default().await?;

            let plugins_dir = Paths::plugins_dir();
            let leftovers = remove_leftovers(plugins_dir, &in_spec).await?;
            if leftovers.removed.is_empty() && leftovers.failed.is_empty() {
                tracing::info!("No leftover plugins to remove");
            }

            lockfile.retain(|name, _| in_spec.contains(name) || leftovers.failed.contains(name));
            lockfile.write().await?;

            if !leftovers.failed.is_empty() {
                bail!("Failed to remove leftover plugins: {}", leftovers.failed.join(", "));
            }

            Ok(())
        }
        PkgCommand::List { verbose: _ } => {
            let lockfile = Lockfile::read_or_default().await?;
            let in_spec: HashSet<String> =
                specs.iter().map(|spec| url_to_dir_name(&spec.url)).collect();
            let leftovers = find_leftovers(Paths::plugins_dir(), &in_spec).await?;
            let mut result = Vec::new();

            for spec in specs {
                let plugin_name: String = url_to_dir_name(&spec.url);

                let target_dir = Paths::plugins_dir().join(&plugin_name);
                let on_disk = tokio::fs::try_exists(&target_dir)
                    .await
                    .inspect_err(|err| {
                        tracing::error!(?err, "Failed to check whether plugin directory exists");
                    })
                    .unwrap_or(false);
                let manifest = if on_disk { Manifest::read(&target_dir).await.ok() } else { None };

                result.push(
                    ListResult::builder()
                        .maybe_manifest(manifest)
                        .on_disk(on_disk)
                        .in_spec(true)
                        .name(plugin_name)
                        .target_dir(target_dir)
                        .url(spec.url)
                        .build(),
                );
            }

            for LeftoverDir { name, path } in leftovers {
                let manifest = Manifest::read(&path).await.ok();

                let url = lockfile.get(&name).map_or("", |entry| &entry.url);
                result.push(
                    ListResult::builder()
                        .maybe_manifest(manifest)
                        .on_disk(true)
                        .in_spec(false)
                        .name(name)
                        .target_dir(path)
                        .url(url.to_owned())
                        .build(),
                );
            }

            result.sort_by(|a, b| a.name.cmp(&b.name));

            match print_list_result(&mut std::io::stdout().lock(), &result) {
                Err(err) if err.kind() != std::io::ErrorKind::BrokenPipe => Err(err.into()),
                _ => Ok(()),
            }
        }
    }
}

async fn remote_specs(
    plugins_spec: &RwLock<Vec<Arc<RwLock<LuaPluginSpec>>>>,
) -> Vec<RemotePluginSpec> {
    let mut specs = HashMap::new();

    for spec in plugins_spec.read().await.iter() {
        if let LuaPluginSpec::Remote(spec) = &*spec.read().await {
            specs.insert(normalize_url(&spec.url).to_string(), spec.clone());
        }
    }

    specs.into_values().collect()
}

#[derive(Debug, Default)]
struct Leftovers {
    removed: Vec<String>,
    failed: Vec<String>,
}

#[derive(Debug)]
struct LeftoverDir {
    name: String,
    path: PathBuf,
}

async fn find_leftovers(plugins_dir: &Path, in_spec: &HashSet<String>) -> Result<Vec<LeftoverDir>> {
    let mut entries =
        tokio::fs::read_dir(plugins_dir).await.context("Failed to read plugins directory")?;
    let mut result = Vec::new();

    while let Some(entry) =
        entries.next_entry().await.context("Failed to read plugins directory")?
    {
        let path = entry.path();
        let file_type = entry
            .file_type()
            .await
            .with_context(|| format!("Failed to get file type of '{}'", path.display()))?;
        if !file_type.is_dir() {
            continue;
        }

        let name = entry.file_name().to_string_lossy().into_owned();
        if in_spec.contains(&name) {
            continue;
        }

        result.push(LeftoverDir { name, path });
    }

    Ok(result)
}

async fn remove_leftovers(plugins_dir: &Path, in_spec: &HashSet<String>) -> Result<Leftovers> {
    let leftovers = find_leftovers(plugins_dir, in_spec).await?;
    let mut result = Leftovers::default();

    for LeftoverDir { name, path } in leftovers {
        match remove_plugin_dir(plugins_dir, &path).await {
            Ok(()) => {
                tracing::info!(plugin = name, "Removed leftover plugin");
                result.removed.push(name);
            }
            Err(err) => {
                tracing::error!(plugin = name, "Failed to remove leftover plugin: {err:#}");
                result.failed.push(name);
            }
        }
    }

    Ok(result)
}

async fn remove_plugin_dir(plugins_dir: &Path, dir: &Path) -> Result<()> {
    let plugins_dir = tokio::fs::canonicalize(plugins_dir).await.with_context(|| {
        format!("Failed to canonicalize plugins directory '{}'", plugins_dir.display())
    })?;
    let canonicalized = tokio::fs::canonicalize(dir)
        .await
        .with_context(|| format!("Failed to canonicalize plugin directory '{}'", dir.display()))?;

    if canonicalized.parent() != Some(plugins_dir.as_path()) {
        bail!(
            "Refusing to remove plugin directory '{}', it is not a subdirectory of the plugins directory",
            canonicalized.display()
        );
    }

    tokio::fs::remove_dir_all(&canonicalized)
        .await
        .with_context(|| format!("Failed to remove plugin directory '{}'", canonicalized.display()))
}

#[rustfmt::skip]
fn print_list_result(out: &mut impl Write, result: &[ListResult]) -> std::io::Result<()> {
    for (i, plugin) in result.iter().enumerate() {
        if i > 0 {
            writeln!(out)?;
        }

        writeln!(out, "plugin {}", plugin.name)?;
        writeln!(out, "    name:    {}", plugin.manifest.as_ref().map_or_else(|| "-", |m| &m.name))?;
        writeln!(out, "    url:     {}", plugin.url)?;
        writeln!(out, "    author:  {}", plugin.manifest.as_ref().map_or_else(|| "-", |m| &m.author))?;
        writeln!(out, "    status:  {}", plugin.status().as_ref())?;
        writeln!(out, "    path:    {}", plugin.target_dir.display())?;
    }

    Ok(())
}

#[derive(Builder)]
struct ListResult {
    manifest: Option<Manifest>,
    name: String,
    target_dir: PathBuf,
    on_disk: bool,
    in_spec: bool,
    url: String,
}

#[derive(strum::AsRefStr)]
enum PluginStatus {
    #[strum(serialize = "installed")]
    Installed,
    #[strum(serialize = "not installed")]
    NotInstalled,
    #[strum(serialize = "broken")]
    Broken,
    #[strum(serialize = "leftover")]
    Leftover,
}

impl ListResult {
    fn status(&self) -> PluginStatus {
        match (self.in_spec, self.on_disk, self.manifest.is_some()) {
            (true, false, _) => PluginStatus::NotInstalled,
            (true, true, true) => PluginStatus::Installed,
            (true, true, false) => PluginStatus::Broken,
            (false, ..) => PluginStatus::Leftover,
        }
    }
}

pub struct AddResult {
    pub manifest: Manifest,
    pub plugin_dir: PathBuf,
}

pub async fn run_add(spec: &RemotePluginSpec, lockfile: &mut Lockfile) -> Result<AddResult> {
    run_inner(spec.clone(), lockfile, Resolution::Locked).await
}

pub async fn run_upgrade(specs: Vec<RemotePluginSpec>, lockfile: &mut Lockfile) -> Result<()> {
    let mut found_plugins = HashSet::new();

    for spec in specs {
        let url = spec.url.clone();
        tracing::info!(url, "Updating plugin");

        let plugin_name = url_to_dir_name(&spec.url);
        found_plugins.insert(plugin_name);

        if let Err(err) = run_inner(spec, lockfile, Resolution::Latest).await {
            tracing::error!(url, "Failed to update plugin");
            tracing::error!("{err:#}");
        }
    }

    lockfile.retain(|name, _| found_plugins.contains(name));

    Ok(())
}

pub async fn run_inner(
    spec: RemotePluginSpec,
    lockfile: &mut Lockfile,
    resolution: Resolution,
) -> Result<AddResult> {
    let plugin_name = url_to_dir_name(&spec.url);
    let target_dir = Paths::plugins_dir().join(&plugin_name);

    let freshly_cloned = ensure_cloned(&target_dir, &spec).await?;

    let result = resolve_and_read(&target_dir, &plugin_name, spec, lockfile, resolution).await;

    if result.is_err()
        && freshly_cloned
        && let Err(err) = remove_plugin_dir(Paths::plugins_dir(), &target_dir).await
    {
        tracing::error!("Failed to clean up freshly cloned plugin: {err:#}");
    }

    result
}

/// Makes sure `target_dir` contains a git repository for `spec`, cloning it if
/// necessary. Returns whether a fresh clone was performed.
async fn ensure_cloned(target_dir: &Path, spec: &RemotePluginSpec) -> Result<bool> {
    let is_repo = tokio::fs::try_exists(target_dir.join(".git")).await.with_context(|| {
        format!("Failed to check whether '{}' is a git repository", target_dir.display())
    })?;

    if is_repo {
        return Ok(false);
    }

    let dir_exists = tokio::fs::try_exists(target_dir).await.with_context(|| {
        format!("Failed to check whether plugin directory exists: '{}'", target_dir.display())
    })?;

    if dir_exists {
        tracing::warn!(
            "Plugin directory '{}' is not a git repository, removing it before cloning",
            target_dir.display()
        );

        remove_plugin_dir(Paths::plugins_dir(), target_dir)
            .await
            .context("Failed to remove stale plugin directory")?;
    }

    tracing::debug!(url = spec.url, "Cloning plugin");

    Git::clone(&spec.url, target_dir, spec.branch.as_deref())
        .await
        .context("Failed to clone plugin")?;

    Ok(true)
}

async fn resolve_and_read(
    target_dir: &Path,
    plugin_name: &str,
    spec: RemotePluginSpec,
    lockfile: &mut Lockfile,
    resolution: Resolution,
) -> Result<AddResult> {
    let current_rev =
        Git::rev(target_dir, "HEAD").await.context("Failed to get plugin's git rev")?;

    let locked_rev = match resolution {
        Resolution::Latest => None,
        Resolution::Locked => lockfile
            .get(plugin_name)
            .and_then(|entry| locked_rev_for_spec(entry, &spec, plugin_name)),
    };

    let pin = spec.pin();
    let target_rev = get_target_rev(
        target_dir,
        spec.branch.as_deref(),
        pin.as_deref(),
        &current_rev,
        locked_rev.as_deref(),
    )
    .await
    .context("Failed to get target revision")?;

    if current_rev == target_rev {
        tracing::debug!(plugin_name, "Plugin is already at up to date");
    } else {
        Git::checkout(target_dir, &target_rev)
            .await
            .context("Failed to checkout plugin revision")?;
    }

    let manifest = Manifest::read(target_dir)
        .await
        .inspect_err(|err| tracing::error!("Failed to read plugin manifest: {err}"))?;

    tracing::info!("Successfully added plugin: {}", manifest.name);
    lockfile.record(plugin_name.to_owned(), spec.branch, pin, spec.url, target_rev);

    Ok(AddResult { manifest, plugin_dir: target_dir.to_path_buf() })
}

async fn get_target_rev(
    repo_dir: &Path,
    branch: Option<&str>,
    pin: Option<&str>,
    current_rev: &str,
    locked_rev: Option<&str>,
) -> Result<String> {
    match locked_rev {
        Some(locked_rev) if current_rev == locked_rev => Ok(current_rev.to_owned()),
        Some(locked_rev) => {
            Git::fetch(repo_dir, None).await.context("Failed to fetch plugin updates")?;
            Ok(locked_rev.to_owned())
        }
        None => {
            Git::fetch(repo_dir, None).await.context("Failed to fetch plugin updates")?;
            if let Some(pin) = pin {
                return Git::rev(repo_dir, &format!("{pin}^{{commit}}"))
                    .await
                    .with_context(|| format!("Failed to resolve '{pin}'"));
            }

            let branch = match branch {
                Some(branch) => branch.to_string(),
                None => {
                    Git::default_branch(repo_dir).await.context("Failed to get default branch")?
                }
            };

            let target = format!("origin/{branch}");
            Git::rev(repo_dir, &target)
                .await
                .with_context(|| format!("Failed to resolve branch '{branch}'"))
        }
    }
}

fn normalize_url(url: &str) -> &str {
    let normalized = url.trim().trim_end_matches('/');
    let normalized = normalized.strip_suffix(".git").unwrap_or(normalized);
    normalized.trim_end_matches('/')
}

fn url_to_dir_name(url: &str) -> String {
    let normalized = normalize_url(url);

    let plugin_name = normalized
        .rsplit('/')
        .next()
        .unwrap_or(normalized)
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect::<String>();

    let mut hasher = Sha256::new();
    hasher.update(normalized.as_bytes());
    let hash = format!("{:x}", hasher.finalize());

    format!("{plugin_name}-{}", &hash[..16])
}

fn locked_rev_for_spec(
    entry: &LockfileEntry,
    spec: &RemotePluginSpec,
    plugin_name: &str,
) -> Option<String> {
    if normalize_url(&entry.url) != normalize_url(&spec.url) {
        tracing::info!(
            plugin = plugin_name,
            locked = entry.url,
            configured = spec.url,
            "Plugin url changed since it was locked, re-resolving"
        );
        return None;
    }

    if entry.branch.as_deref() != spec.branch.as_deref() {
        tracing::info!(
            plugin = plugin_name,
            locked = ?entry.branch,
            configured = ?spec.branch,
            "Plugin branch changed since it was locked, re-resolving"
        );
        return None;
    }

    let pin = spec.pin();
    if entry.pin != pin {
        tracing::info!(
            plugin = plugin_name,
            locked = ?entry.pin,
            configured = ?pin,
            "Plugin tag or commit changed since it was locked, re-resolving"
        );
        return None;
    }

    Some(entry.rev.clone())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    Locked,
    Latest,
}
