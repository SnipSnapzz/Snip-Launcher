use crate::model::ResolvedLaunch;
use anyhow::{Context, Result};
use reqwest::Client;
use serde::Deserialize;
use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::io::Write;
use std::path::{Path, PathBuf};
use tokio::fs;
use tokio::time::{Duration, sleep};

const MC_MANIFEST_URL: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
const FABRIC_PROFILE_URL: &str =
    "https://meta.fabricmc.net/v2/versions/loader/{mc}/{loader}/profile/json";

#[derive(Debug)]
pub struct NativeLaunchPlan {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub required_java_major: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct VersionManifest {
    versions: Vec<ManifestVersion>,
}

#[derive(Debug, Deserialize)]
struct ManifestVersion {
    id: String,
    url: String,
}

#[derive(Debug, Deserialize, Clone)]
struct VersionJson {
    id: String,
    #[serde(rename = "mainClass")]
    main_class: String,
    assets: String,
    #[serde(rename = "assetIndex")]
    asset_index: AssetIndexInfo,
    #[serde(default)]
    arguments: Option<VersionArguments>,
    #[serde(default, rename = "minecraftArguments")]
    legacy_minecraft_arguments: Option<String>,
    downloads: VersionDownloads,
    #[serde(default)]
    libraries: Vec<VersionLibrary>,
    #[serde(default, rename = "javaVersion")]
    java_version: Option<JavaVersionInfo>,
}

#[derive(Debug, Deserialize, Clone)]
struct FabricProfileJson {
    id: Option<String>,
    #[serde(default, rename = "mainClass")]
    main_class: Option<String>,
    #[serde(default)]
    arguments: Option<VersionArguments>,
    #[serde(default, rename = "minecraftArguments")]
    legacy_minecraft_arguments: Option<String>,
    #[serde(default)]
    libraries: Vec<VersionLibrary>,
    #[serde(default, rename = "javaVersion")]
    java_version: Option<JavaVersionInfo>,
}

#[derive(Debug, Deserialize, Clone)]
struct JavaVersionInfo {
    #[serde(rename = "majorVersion")]
    major_version: u32,
}

#[derive(Debug, Deserialize, Clone)]
struct AssetIndexInfo {
    id: String,
    url: String,
}

#[derive(Debug, Deserialize, Clone)]
struct VersionArguments {
    #[serde(default)]
    game: Vec<ArgumentEntry>,
    #[serde(default)]
    jvm: Vec<ArgumentEntry>,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(untagged)]
enum ArgumentEntry {
    String(String),
    RuleArg {
        rules: Vec<RuleEntry>,
        value: RuleValue,
    },
}

#[derive(Debug, Deserialize, Clone)]
#[serde(untagged)]
enum RuleValue {
    String(String),
    Strings(Vec<String>),
}

#[derive(Debug, Deserialize, Clone)]
struct RuleEntry {
    action: String,
    #[serde(default)]
    os: Option<RuleOs>,
    #[serde(default)]
    features: Option<HashMap<String, bool>>,
}

#[derive(Debug, Deserialize, Clone)]
struct RuleOs {
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug, Deserialize, Clone)]
struct VersionDownloads {
    client: DownloadArtifact,
}

#[derive(Debug, Deserialize, Clone)]
struct VersionLibrary {
    #[serde(default)]
    rules: Vec<RuleEntry>,
    #[serde(default)]
    downloads: Option<LibraryDownloads>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    url: Option<String>,
}

#[derive(Debug, Deserialize, Clone)]
struct LibraryDownloads {
    #[serde(default)]
    artifact: Option<DownloadArtifact>,
    #[serde(default)]
    classifiers: HashMap<String, DownloadArtifact>,
}

#[derive(Debug, Deserialize, Clone)]
struct DownloadArtifact {
    url: String,
    path: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AssetIndex {
    objects: HashMap<String, AssetObject>,
}

#[derive(Debug, Deserialize)]
struct AssetObject {
    hash: String,
}

pub async fn prepare_native_launch(launch: &ResolvedLaunch) -> Result<NativeLaunchPlan> {
    let client = Client::builder()
        .user_agent("snip-launcher/0.1.0")
        .build()
        .context("Failed to create HTTP client")?;

    let base = PathBuf::from(&launch.path);
    let game_dir = base.join("minecraft");
    fs::create_dir_all(&game_dir).await?;
    append_native_log(&base, "Native launch prep started.");
    let snip_data = base.join(".snip");
    let versions_root = snip_data.join("versions");
    let libs_root = snip_data.join("libraries");
    let assets_root = snip_data.join("assets");
    let natives_root = snip_data.join("natives").join(&launch.version);

    fs::create_dir_all(&versions_root).await?;
    fs::create_dir_all(&libs_root).await?;
    fs::create_dir_all(assets_root.join("indexes")).await?;
    fs::create_dir_all(assets_root.join("objects")).await?;
    fs::create_dir_all(&natives_root).await?;

    append_native_log(&base, "Downloading version metadata.");
    let base_version_json = download_version_json(&client, &launch.version).await?;
    let version_json = apply_loader_profile(&client, launch, base_version_json, &base).await?;

    let client_jar_path = base.join("client.jar");
    append_native_log(&base, "Ensuring client jar exists.");
    download_file_if_missing(&client, &version_json.downloads.client, &client_jar_path).await?;

    let features = launch_features(launch);
    let mut classpath_entries: Vec<PathBuf> = Vec::new();
    append_native_log(&base, "Resolving and downloading libraries.");
    for lib in &version_json.libraries {
        if !rules_allow(&lib.rules, &features) {
            continue;
        }
        if let Some(artifact) = resolve_library_artifact(lib) {
            let path = artifact
                .path
                .as_ref()
                .map(|rel| libs_root.join(rel))
                .context("Library artifact missing path")?;
            download_file_if_missing(&client, &artifact, &path).await?;
            classpath_entries.push(path);
        }
        if let Some(downloads) = &lib.downloads {
            if let Some(natives) = downloads
                .classifiers
                .get("natives-linux")
                .or_else(|| downloads.classifiers.get("natives-linux-64"))
            {
                let path = natives
                    .path
                    .as_ref()
                    .map(|rel| libs_root.join(rel))
                    .context("Native artifact missing path")?;
                download_file_if_missing(&client, natives, &path).await?;
                extract_natives(&path, &natives_root)?;
            }
        }
    }
    classpath_entries.push(client_jar_path.clone());
    let classpath = classpath_entries
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect::<Vec<_>>()
        .join(":");

    let index_url = &version_json.asset_index.url;
    let assets_index_path = assets_root
        .join("indexes")
        .join(format!("{}.json", &version_json.asset_index.id));
    if !assets_index_path.exists() {
        append_native_log(&base, "Downloading asset index.");
        let bytes = download_bytes_with_retries(&client, &index_url, "asset index").await?;
        fs::write(&assets_index_path, &bytes).await?;
    }
    let assets_index: AssetIndex = serde_json::from_slice(
        &fs::read(&assets_index_path)
            .await
            .with_context(|| format!("Failed to read {}", assets_index_path.display()))?,
    )
    .context("Failed to parse asset index JSON")?;
    append_native_log(&base, "Ensuring game assets are present.");
    for object in assets_index.objects.values() {
        let Some(prefix) = object.hash.get(0..2) else {
            append_native_log(
                &base,
                "Skipping asset object with invalid hash (too short).",
            );
            continue;
        };
        let obj_path = assets_root.join("objects").join(prefix).join(&object.hash);
        if !obj_path.exists() {
            if let Some(parent) = obj_path.parent() {
                fs::create_dir_all(parent).await?;
            }
            let url = format!(
                "https://resources.download.minecraft.net/{}/{}",
                prefix, object.hash
            );
            let bytes = download_bytes_with_retries(&client, &url, "asset object").await?;
            fs::write(&obj_path, &bytes).await?;
        }
    }

    let mut replacements = HashMap::new();
    replacements.insert("auth_player_name".to_string(), launch.account_name.clone().unwrap_or_else(|| "Player".to_string()));
    replacements.insert("version_name".to_string(), version_json.id.clone());
    replacements.insert(
        "game_directory".to_string(),
        game_dir.to_string_lossy().to_string(),
    );
    replacements.insert("assets_root".to_string(), assets_root.to_string_lossy().to_string());
    replacements.insert("assets_index_name".to_string(), version_json.assets.clone());
    replacements.insert(
        "auth_uuid".to_string(),
        launch
            .account_uuid
            .clone()
            .unwrap_or_else(|| "00000000000000000000000000000000".to_string()),
    );
    replacements.insert(
        "auth_access_token".to_string(),
        launch.account_access_token.clone().unwrap_or_default(),
    );
    replacements.insert("user_type".to_string(), "msa".to_string());
    replacements.insert("version_type".to_string(), "release".to_string());
    replacements.insert(
        "natives_directory".to_string(),
        natives_root.to_string_lossy().to_string(),
    );
    replacements.insert("launcher_name".to_string(), "snip-launcher".to_string());
    replacements.insert("launcher_version".to_string(), "0.1.0".to_string());
    replacements.insert("classpath".to_string(), classpath.clone());
    replacements.insert("classpath_separator".to_string(), ":".to_string());

    let mut jvm_args = resolve_arguments(
        version_json.arguments.as_ref().map(|a| &a.jvm),
        &replacements,
        &features,
    );
    if jvm_args.is_empty() {
        jvm_args.push(format!(
            "-Djava.library.path={}",
            natives_root.to_string_lossy()
        ));
        jvm_args.push("-cp".to_string());
        jvm_args.push(classpath.clone());
    }

    let game_args = if let Some(arguments) = &version_json.arguments {
        resolve_arguments(Some(&arguments.game), &replacements, &features)
    } else {
        version_json
            .legacy_minecraft_arguments
            .as_deref()
            .unwrap_or("")
            .split_whitespace()
            .map(|arg| replace_tokens(arg, &replacements))
            .collect()
    };
    let game_args = sanitize_game_args(game_args);

    let mut args = jvm_args;
    args.push(version_json.main_class.clone());
    args.extend(game_args);
    append_native_log(&base, "Native launch prep complete.");

    Ok(NativeLaunchPlan {
        program: "java".to_string(),
        args,
        cwd: game_dir,
        required_java_major: version_json.java_version.map(|v| v.major_version),
    })
}

async fn apply_loader_profile(
    client: &Client,
    launch: &ResolvedLaunch,
    mut base: VersionJson,
    instance_root: &Path,
) -> Result<VersionJson> {
    let is_fabric = launch.loader_uid.as_deref() == Some("net.fabricmc.fabric-loader");
    let Some(loader_version) = launch.loader_version.as_deref() else {
        return Ok(base);
    };
    if !is_fabric {
        return Ok(base);
    }

    append_native_log(
        instance_root,
        &format!(
            "Applying Fabric loader profile {} for Minecraft {}.",
            loader_version, launch.version
        ),
    );
    let url = FABRIC_PROFILE_URL
        .replace("{mc}", &launch.version)
        .replace("{loader}", loader_version);
    let profile_bytes = download_bytes_with_retries(client, &url, "fabric loader profile")
        .await
        .context("Failed to download Fabric loader profile")?;
    let profile: FabricProfileJson = serde_json::from_slice(&profile_bytes)
        .context("Failed to parse Fabric loader profile JSON")?;

    base.id = profile
        .id
        .unwrap_or_else(|| format!("{}-fabric-{}", launch.version, loader_version));
    if let Some(main_class) = profile.main_class {
        base.main_class = main_class;
    }
    base.arguments = merge_arguments(base.arguments, profile.arguments);
    if profile.legacy_minecraft_arguments.is_some() {
        base.legacy_minecraft_arguments = profile.legacy_minecraft_arguments;
    }
    if let Some(profile_java) = profile.java_version {
        let existing = base.java_version.as_ref().map(|v| v.major_version).unwrap_or(0);
        if profile_java.major_version > existing {
            base.java_version = Some(profile_java);
        }
    }
    base.libraries.extend(profile.libraries);
    Ok(base)
}

fn merge_arguments(
    base: Option<VersionArguments>,
    overlay: Option<VersionArguments>,
) -> Option<VersionArguments> {
    match (base, overlay) {
        (Some(mut b), Some(mut o)) => {
            b.jvm.append(&mut o.jvm);
            b.game.append(&mut o.game);
            Some(b)
        }
        (None, Some(o)) => Some(o),
        (Some(b), None) => Some(b),
        (None, None) => None,
    }
}

fn resolve_library_artifact(lib: &VersionLibrary) -> Option<DownloadArtifact> {
    if let Some(downloads) = &lib.downloads {
        if let Some(artifact) = &downloads.artifact {
            return Some(artifact.clone());
        }
    }
    let coordinate = lib.name.as_deref()?;
    let (path, _file_name) = maven_coordinate_to_path(coordinate)?;
    let mut base_url = lib
        .url
        .clone()
        .unwrap_or_else(|| "https://libraries.minecraft.net/".to_string());
    if !base_url.ends_with('/') {
        base_url.push('/');
    }
    Some(DownloadArtifact {
        url: format!("{}{}", base_url, path),
        path: Some(path),
    })
}

fn maven_coordinate_to_path(coordinate: &str) -> Option<(String, String)> {
    let mut parts = coordinate.split(':');
    let group = parts.next()?;
    let artifact = parts.next()?;
    let mut version_part = parts.next()?.to_string();
    let classifier = parts.next().map(|s| s.to_string());

    let mut ext = "jar".to_string();
    if let Some((ver, e)) = parse_value_and_ext(&version_part) {
        version_part = ver;
        ext = e;
    }
    let mut classifier_clean = classifier;
    if let Some(existing) = classifier_clean.as_mut() {
        if let Some((c, e)) = parse_value_and_ext(existing) {
            *existing = c;
            ext = e;
        }
    }

    let group_path = group.replace('.', "/");
    let base_dir = format!("{}/{}/{}/", group_path, artifact, version_part);
    let file_name = if let Some(classifier) = classifier_clean {
        format!("{}-{}-{}.{}", artifact, version_part, classifier, ext)
    } else {
        format!("{}-{}.{}", artifact, version_part, ext)
    };
    Some((format!("{}{}", base_dir, file_name), file_name))
}

fn parse_value_and_ext(input: &str) -> Option<(String, String)> {
    let (value, ext) = input.split_once('@')?;
    Some((value.to_string(), ext.to_string()))
}

fn resolve_arguments(
    entries: Option<&Vec<ArgumentEntry>>,
    replacements: &HashMap<String, String>,
    features: &HashMap<String, bool>,
) -> Vec<String> {
    let mut out = Vec::new();
    let Some(entries) = entries else {
        return out;
    };
    for entry in entries {
        match entry {
            ArgumentEntry::String(value) => out.push(replace_tokens(value, replacements)),
            ArgumentEntry::RuleArg { rules, value } => {
                if !rules_allow(rules, features) {
                    continue;
                }
                match value {
                    RuleValue::String(s) => out.push(replace_tokens(s, replacements)),
                    RuleValue::Strings(values) => {
                        for v in values {
                            out.push(replace_tokens(v, replacements));
                        }
                    }
                }
            }
        }
    }
    out
}

fn rules_allow(rules: &[RuleEntry], features: &HashMap<String, bool>) -> bool {
    if rules.is_empty() {
        return true;
    }
    let mut allowed = false;
    for rule in rules {
        if !rule_matches(rule, features) {
            continue;
        }
        allowed = rule.action == "allow";
    }
    allowed
}

fn rule_matches(rule: &RuleEntry, features: &HashMap<String, bool>) -> bool {
    if let Some(os) = &rule.os {
        if let Some(name) = &os.name {
            if name != "linux" {
                return false;
            }
        }
    }
    if let Some(rule_features) = &rule.features {
        for (key, expected) in rule_features {
            let actual = features.get(key).copied().unwrap_or(false);
            if actual != *expected {
                return false;
            }
        }
    }
    true
}

fn replace_tokens(input: &str, replacements: &HashMap<String, String>) -> String {
    let mut out = input.to_string();
    for (key, value) in replacements {
        out = out.replace(&format!("${{{key}}}"), value);
    }
    out
}

fn sanitize_game_args(args: Vec<String>) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len());
    let mut idx = 0usize;
    while idx < args.len() {
        let arg = &args[idx];

        // Quick-play options are mutually exclusive; for normal launches we omit them all unless
        // explicitly supported/selected by a higher-level launcher flow.
        if matches!(
            arg.as_str(),
            "--quickPlayPath"
                | "--quickPlaySingleplayer"
                | "--quickPlayMultiplayer"
                | "--quickPlayRealms"
        ) {
            if idx + 1 < args.len() && !args[idx + 1].starts_with("--") {
                idx += 2;
            } else {
                idx += 1;
            }
            continue;
        }

        // Drop unresolved templated arguments from metadata.
        if arg.contains("${") {
            idx += 1;
            continue;
        }
        if arg.trim().is_empty() {
            idx += 1;
            continue;
        }

        out.push(arg.clone());
        idx += 1;
    }
    out
}

fn launch_features(launch: &ResolvedLaunch) -> HashMap<String, bool> {
    let mut features = HashMap::new();
    features.insert("is_demo_user".to_string(), !launch.account_access_token.as_ref().is_some_and(|t| !t.is_empty()));
    features.insert("has_custom_resolution".to_string(), false);
    features.insert("has_quick_plays_support".to_string(), false);
    features.insert("is_quick_play_singleplayer".to_string(), false);
    features.insert("is_quick_play_multiplayer".to_string(), false);
    features.insert("is_quick_play_realms".to_string(), false);
    features
}

async fn download_version_json(client: &Client, version: &str) -> Result<VersionJson> {
    let manifest_bytes =
        download_bytes_with_retries(client, MC_MANIFEST_URL, "Minecraft version manifest")
            .await
            .context("Failed to download Minecraft version manifest")?;
    let manifest: VersionManifest = serde_json::from_slice(&manifest_bytes)
        .context("Failed to parse Minecraft version manifest")?;

    let version_entry = manifest
        .versions
        .into_iter()
        .find(|entry| entry.id == version)
        .with_context(|| format!("Minecraft version not found in official manifest: {version}"))?;

    let version_bytes = download_bytes_with_retries(client, &version_entry.url, "version metadata")
        .await
        .context("Failed to download version metadata")?;
    serde_json::from_slice::<VersionJson>(&version_bytes).context("Failed to parse version metadata")
}

async fn download_file_if_missing(client: &Client, artifact: &DownloadArtifact, dest: &Path) -> Result<()> {
    if dest.exists() {
        return Ok(());
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).await?;
    }
    let bytes = download_bytes_with_retries(client, &artifact.url, "artifact")
        .await
        .with_context(|| format!("Failed to download {}", artifact.url))?;
    fs::write(dest, &bytes)
        .await
        .with_context(|| format!("Failed to write {}", dest.display()))?;
    Ok(())
}

fn extract_natives(native_jar: &Path, output_dir: &Path) -> Result<()> {
    let bytes = std::fs::read(native_jar)
        .with_context(|| format!("Failed to read {}", native_jar.display()))?;
    let reader = Cursor::new(bytes);
    let mut zip = zip::ZipArchive::new(reader).context("Failed to read native zip archive")?;
    for i in 0..zip.len() {
        let mut file = zip.by_index(i).context("Failed to access native archive entry")?;
        let name = file.name().to_string();
        if name.starts_with("META-INF/") || name.ends_with('/') {
            continue;
        }
        let out_path = output_dir.join(&name);
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("Failed to create {}", parent.display()))?;
        }
        let mut out_file = std::fs::File::create(&out_path)
            .with_context(|| format!("Failed to create {}", out_path.display()))?;
        let mut buffer = Vec::new();
        file.read_to_end(&mut buffer)
            .context("Failed to read native archive entry")?;
        std::io::Write::write_all(&mut out_file, &buffer)
            .with_context(|| format!("Failed to write {}", out_path.display()))?;
    }
    Ok(())
}

async fn download_bytes_with_retries(client: &Client, url: &str, label: &str) -> Result<Vec<u8>> {
    let mut last_error: Option<anyhow::Error> = None;
    for attempt in 1..=3 {
        let result = async {
            let response = client
                .get(url)
                .send()
                .await
                .with_context(|| format!("Failed to download {label}"))?;
            let response = response
                .error_for_status()
                .with_context(|| format!("{label} response was not successful"))?;
            let bytes = response
                .bytes()
                .await
                .with_context(|| format!("Failed to read {label} response body"))?;
            Ok::<Vec<u8>, anyhow::Error>(bytes.to_vec())
        }
        .await;

        match result {
            Ok(bytes) => return Ok(bytes),
            Err(err) => {
                last_error = Some(err.context(format!(
                    "{label} attempt {attempt}/3 failed for {}",
                    url
                )));
                if attempt < 3 {
                    sleep(Duration::from_millis(450 * attempt as u64)).await;
                }
            }
        }
    }

    Err(last_error.unwrap_or_else(|| anyhow::anyhow!("Unknown download failure for {label}")))
}

fn append_native_log(instance_root: &Path, message: &str) {
    let logs_dir = instance_root.join(".snip").join("logs");
    if std::fs::create_dir_all(&logs_dir).is_err() {
        return;
    }
    let log_file = logs_dir.join("latest.log");
    let mut file = match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_file)
    {
        Ok(file) => file,
        Err(_) => return,
    };
    let timestamp = chrono_like_now();
    let _ = writeln!(file, "[{}] {}", timestamp, message);
}

fn chrono_like_now() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    now.to_string()
}
