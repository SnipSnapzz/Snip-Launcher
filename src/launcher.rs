use crate::config::AppConfig;
use crate::instance_creation::{CreatePrismInstanceRequest, create_prism_instance};
use crate::model::{Instance, LaunchRequest, ResolvedLaunch};
use anyhow::{Context, Result};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;
use std::io::Write;
use std::process::Stdio;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::process::Command;
use tokio::task::JoinSet;
use tokio::time::{Duration as TokioDuration, timeout};

pub struct Launcher {
    pub config: AppConfig,
    pub config_path: PathBuf,
}

#[derive(Debug, Clone)]
pub struct CreateInstanceInput {
    pub name: String,
    pub version: String,
    pub target_dir: PathBuf,
    pub icon_key: String,
    pub loader_uid: Option<String>,
    pub loader_version: Option<String>,
    pub java_path: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CreateInstanceDefaults {
    pub minecraft_version: String,
    pub loader_uid: Option<String>,
    pub loader_version: Option<String>,
}

impl Launcher {
    pub async fn new(config_path: PathBuf) -> Result<Self> {
        let config = crate::config::ensure_config(&config_path).await?;
        Ok(Self {
            config,
            config_path,
        })
    }

    pub fn list_instances(&self) -> &[Instance] {
        &self.config.instances
    }

    pub fn assign_account(&mut self, instance_id: &str, account_id: Option<String>) -> Result<()> {
        let instance = self
            .config
            .find_instance_mut(instance_id)
            .with_context(|| format!("Instance not found: {}", instance_id))?;
        instance.assign_account(account_id);
        Ok(())
    }

    pub fn assign_proxy(&mut self, instance_id: &str, proxy_id: Option<String>) -> Result<()> {
        let instance = self
            .config
            .find_instance_mut(instance_id)
            .with_context(|| format!("Instance not found: {}", instance_id))?;
        instance.assign_proxy(proxy_id);
        Ok(())
    }

    pub async fn save(&self) -> Result<()> {
        crate::config::save_config(&self.config_path, &self.config).await
    }

    pub async fn login_microsoft_account(&mut self, open_browser: bool) -> Result<String> {
        const PRISM_MSA_CLIENT_ID: &str = "c36a9fb6-4f2a-41ff-90bd-ae7cc92031eb";
        let login = crate::auth::prism_device_code_login(PRISM_MSA_CLIENT_ID, open_browser).await?;

        let mut account = crate::model::Account::new(login.profile_name, "Microsoft");
        account.auth_token = Some(login.access_token);
        account.refresh_token = login.refresh_token;
        account.msa_access_token = Some(login.msa_access_token);
        account.profile_id = login.profile_id;
        account.user_hash = Some(login.user_hash);
        account.owns_minecraft = login.owns_minecraft;
        account.token_expires_in = Some(login.token_expires_in);

        let account_name = account.name.clone();
        self.config.accounts.push(account);
        self.save().await?;
        Ok(account_name)
    }

    pub async fn create_instance(&mut self, input: CreateInstanceInput) -> Result<String> {
        let instance_name = input.name.trim().to_string();
        if instance_name.is_empty() {
            anyhow::bail!("Instance name is required");
        }
        let instance_version = input.version.trim().to_string();
        if instance_version.is_empty() {
            anyhow::bail!("Minecraft version is required");
        }

        let target_dir = if input.target_dir.as_os_str().is_empty() {
            self.next_snip_instance_path(&instance_name)?
        } else {
            input.target_dir.clone()
        };

        let (loader_uid, loader_version) = self
            .resolve_loader_defaults(&instance_version, input.loader_uid, input.loader_version)
            .await?;

        create_prism_instance(&CreatePrismInstanceRequest {
            name: instance_name.clone(),
            version: instance_version.clone(),
            target_dir: target_dir.clone(),
            icon_key: input.icon_key.clone(),
            loader_uid: loader_uid.clone(),
            loader_version: loader_version.clone(),
            java_path: input.java_path.clone(),
        })
        .await?;

        let mut instance = Instance::new(instance_name, instance_version, target_dir.to_string_lossy().to_string());
        instance.icon_key = Some(input.icon_key);
        instance.loader_uid = loader_uid;
        instance.loader_version = loader_version;
        // Snip Launcher owns launch planning and download flow for its managed instances.
        // Keep a Java launch baseline instead of delegating to an external Prism binary.
        instance.launch_program = "java".to_string();
        instance.launch_args = vec![
            "-Xmx2G".to_string(),
            "-jar".to_string(),
            "client.jar".to_string(),
        ];

        let created_id = instance.id.clone();
        self.config.instances.push(instance);
        self.save().await?;
        Ok(created_id)
    }

    pub async fn suggested_instance_defaults(&self) -> Result<CreateInstanceDefaults> {
        let mc_version = latest_minecraft_release_version().await?;
        let fabric = latest_fabric_loader_version(&mc_version).await.ok();
        Ok(CreateInstanceDefaults {
            minecraft_version: mc_version,
            loader_uid: fabric
                .as_ref()
                .map(|_| "net.fabricmc.fabric-loader".to_string()),
            loader_version: fabric,
        })
    }

    pub async fn delete_instance(&mut self, instance_id: &str, delete_files: bool) -> Result<String> {
        let position = self
            .config
            .instances
            .iter()
            .position(|instance| instance.id == instance_id)
            .with_context(|| format!("Instance not found: {}", instance_id))?;
        let instance = self.config.instances[position].clone();

        if delete_files {
            let path = PathBuf::from(instance.path.clone());
            if path.exists() {
                if !path.join("instance.cfg").exists() {
                    anyhow::bail!(
                        "Refusing to delete '{}': missing instance.cfg marker file",
                        path.display()
                    );
                }
                tokio::fs::remove_dir_all(&path)
                    .await
                    .with_context(|| format!("Failed to delete instance directory {}", path.display()))?;
            }
        }

        self.config.instances.remove(position);
        self.save().await?;
        Ok(instance.name)
    }

    async fn resolve_loader_defaults(
        &self,
        mc_version: &str,
        loader_uid: Option<String>,
        loader_version: Option<String>,
    ) -> Result<(Option<String>, Option<String>)> {
        match (loader_uid, loader_version) {
            (Some(uid), Some(version)) => Ok((Some(uid), Some(version))),
            (None, None) => {
                let fabric = latest_fabric_loader_version(mc_version).await.ok();
                if let Some(fabric_version) = fabric {
                    Ok((Some("net.fabricmc.fabric-loader".to_string()), Some(fabric_version)))
                } else {
                    Ok((None, None))
                }
            }
            _ => anyhow::bail!("Both loader uid and loader version are required when specifying loader"),
        }
    }

    fn next_snip_instance_path(&self, name: &str) -> Result<PathBuf> {
        let base = snip_instances_root()?;
        std::fs::create_dir_all(&base)
            .with_context(|| format!("Failed to create instances directory {}", base.display()))?;
        let mut candidate = base.join(sanitize_instance_dir_name(name));
        let mut suffix = 2usize;
        while candidate.exists() {
            candidate = base.join(format!("{}-{}", sanitize_instance_dir_name(name), suffix));
            suffix += 1;
        }
        Ok(candidate)
    }

    pub fn resolve_launch(&self, request: LaunchRequest) -> Result<ResolvedLaunch> {
        let instance = self
            .config
            .find_instance(&request.instance_id)
            .with_context(|| format!("Instance not found: {}", request.instance_id))?;

        let resolved_account_id = request
            .account_id
            .clone()
            .or_else(|| instance.assigned_account.clone());
        let resolved_proxy_id = request
            .proxy_id
            .clone()
            .or_else(|| instance.proxy_id.clone());

        let resolved_account = resolved_account_id
            .as_deref()
            .and_then(|account_id| self.config.find_account(account_id))
            .cloned();
        if resolved_account_id.is_some() && resolved_account.is_none() {
            anyhow::bail!(
                "Assigned account not found for instance {} ({})",
                instance.name,
                instance.id
            );
        }

        let resolved_proxy = resolved_proxy_id
            .as_deref()
            .and_then(|proxy_id| self.config.find_proxy(proxy_id))
            .cloned();
        if resolved_proxy_id.is_some() && resolved_proxy.is_none() {
            anyhow::bail!(
                "Assigned proxy not found for instance {} ({})",
                instance.name,
                instance.id
            );
        }

        let effective_headless = request.headless || instance.headless;
        let proxy_endpoint = resolved_proxy.as_ref().map(|proxy| {
            let auth = match (&proxy.username, &proxy.password) {
                (Some(user), Some(pass)) => format!("{user}:{pass}@"),
                _ => String::new(),
            };
            format!("http://{}{}:{}", auth, proxy.host, proxy.port)
        });

        let (launch_program, launch_args) = effective_launch_command(instance)?;

        let account_uuid = resolved_account
            .as_ref()
            .and_then(|account| account.profile_id.clone());
        let account_access_token = resolved_account
            .as_ref()
            .and_then(|account| account.auth_token.clone());
        let account_name = resolved_account.as_ref().map(|account| account.name.clone());

        Ok(ResolvedLaunch {
            instance_id: instance.id.clone(),
            instance_name: instance.name.clone(),
            version: instance.version.clone(),
            path: instance.path.clone(),
            config_path: self.config_path.to_string_lossy().to_string(),
            loader_uid: instance.loader_uid.clone(),
            loader_version: instance.loader_version.clone(),
            account_id: resolved_account.as_ref().map(|account| account.id.clone()),
            account_name,
            account_uuid,
            account_access_token,
            proxy_id: resolved_proxy.as_ref().map(|proxy| proxy.id.clone()),
            proxy_name: resolved_proxy.map(|proxy| proxy.name),
            proxy_endpoint,
            headless: effective_headless,
            launch_program,
            launch_args,
            extra_args: request.extra_args,
        })
    }

    pub fn build_assigned_launch_requests(
        &self,
        headless: bool,
        proxy_id_override: Option<String>,
        extra_args: Vec<String>,
    ) -> Vec<LaunchRequest> {
        self.config
            .instances
            .iter()
            .filter(|instance| instance.assigned_account.is_some())
            .map(|instance| LaunchRequest {
                instance_id: instance.id.clone(),
                account_id: None,
                headless,
                proxy_id: proxy_id_override.clone(),
                extra_args: extra_args.clone(),
            })
            .collect()
    }

    pub fn resolve_launches(&self, requests: Vec<LaunchRequest>) -> Result<Vec<ResolvedLaunch>> {
        requests
            .into_iter()
            .map(|request| self.resolve_launch(request))
            .collect()
    }

    pub async fn execute_resolved_launches(
        &mut self,
        launches: Vec<ResolvedLaunch>,
        max_concurrency: usize,
    ) -> Result<()> {
        if launches.is_empty() {
            tracing::warn!("No launches were requested");
            return Ok(());
        }

        let concurrency = max_concurrency.max(1);
        let now = current_unix_timestamp();
        for launch in &launches {
            if let Some(instance) = self.config.find_instance_mut(&launch.instance_id) {
                instance.status = crate::model::InstanceStatus::Running;
                instance.running_pid = None;
                instance.last_launch = Some(now);
            }
        }
        self.save().await?;

        let mut join_set = JoinSet::new();
        let mut in_flight = 0usize;
        let mut queued = launches.into_iter();
        let mut failures: Vec<(String, anyhow::Error)> = Vec::new();

        loop {
            while in_flight < concurrency {
                let Some(launch) = queued.next() else {
                    break;
                };
                in_flight += 1;
                join_set.spawn(Self::run_single_launch(launch));
            }

            if in_flight == 0 {
                break;
            }

            let joined = join_set
                .join_next()
                .await
                .context("Failed to join launch task")?;
            let launch_result = joined.context("Launch task panicked")?;
            if let Err(err) = launch_result {
                let instance_id = err.0;
                let launch_err = err.1;
                if let Some(instance) = self.config.find_instance_mut(&instance_id) {
                    instance.status = crate::model::InstanceStatus::Error;
                    instance.running_pid = None;
                }
                let _ = Self::update_instance_runtime_state_in_config(
                    &self.config_path.to_string_lossy(),
                    &instance_id,
                    crate::model::InstanceStatus::Error,
                    None,
                )
                .await;
                failures.push((instance_id, launch_err));
            }
            in_flight -= 1;
        }

        if !failures.is_empty() {
            let names = failures
                .iter()
                .map(|(id, err)| format!("{id}: {err}"))
                .collect::<Vec<_>>()
                .join(", ");
            anyhow::bail!("One or more launches failed: {names}");
        }

        Ok(())
    }

    async fn run_single_launch(launch: ResolvedLaunch) -> std::result::Result<(), (String, anyhow::Error)> {
        let account_label = launch.account_name.as_deref().unwrap_or("<none>");
        let proxy_label = launch.proxy_name.as_deref().unwrap_or("<none>");
        let instance_root = PathBuf::from(&launch.path);
        append_instance_log(
            &instance_root,
            &format!(
                "Preparing launch instance='{}' version='{}'",
                launch.instance_name, launch.version
            ),
        );

        tracing::info!(
            instance = %launch.instance_name,
            account = account_label,
            proxy = proxy_label,
            headless = launch.headless,
            "Starting launch flow"
        );

        println!("Preparing launch for instance '{}':", launch.instance_name);
        println!("  Version: {}", launch.version);
        println!("  Path: {}", launch.path);
        println!("  Account: {}", account_label);
        println!("  Proxy: {}", proxy_label);
        println!("  Launch program: {}", launch.launch_program);
        println!("  Launch args: {:?}", launch.launch_args);
        println!("  Headless: {}", launch.headless);
        println!("  Extra args: {:?}", launch.extra_args);

        let mut launch_program = launch.launch_program.clone();
        let mut launch_args = launch.launch_args.clone();
        let mut launch_cwd = PathBuf::from(&launch.path);
        let mut required_java_major: Option<u32> = None;

        let path = Path::new(&launch.path);
        if !path.is_dir() {
            append_instance_log(
                &instance_root,
                &format!("Launch failed: missing instance dir {}", path.display()),
            );
            return Err((
                launch.instance_id.clone(),
                anyhow::anyhow!(
                    "Instance path does not exist or is not a directory: {}",
                    path.display()
                ),
            ));
        }
        if is_prism_backend_command(&launch_program, &launch_args) {
            append_instance_log(
                &instance_root,
                "Detected Prism backend launch command; switching to native Java pipeline.",
            );
            launch_program = "java".to_string();
            launch_args = vec![
                "-Xmx2G".to_string(),
                "-jar".to_string(),
                "client.jar".to_string(),
            ];
        }
        if looks_like_java_jar_launch(&launch_program, &launch_args) {
            append_instance_log(
                &instance_root,
                "Preparing native Minecraft runtime (version metadata, libraries, assets).",
            );
            let native_plan = crate::minecraft_native::prepare_native_launch(&launch).await.map_err(|err| {
                (
                    launch.instance_id.clone(),
                    anyhow::anyhow!("Failed to prepare native Minecraft launch: {err}"),
                )
            })?;
            launch_program = native_plan.program;
            launch_args = native_plan.args;
            launch_cwd = native_plan.cwd;
            required_java_major = native_plan.required_java_major;
            append_instance_log(&instance_root, "Native Minecraft runtime prepared.");
        }
        if is_java_program(&launch_program) {
            sanitize_java_args_for_runtime(&launch_program, &mut launch_args, &instance_root);
            if let Some(required) = required_java_major {
                match ensure_compatible_java_runtime(required, &launch_program, &instance_root).await {
                    Ok(program) => {
                        launch_program = program;
                        sanitize_java_args_for_runtime(
                            &launch_program,
                            &mut launch_args,
                            &instance_root,
                        );
                    }
                    Err(err) => {
                        return Err((
                            launch.instance_id.clone(),
                            anyhow::anyhow!(
                                "Minecraft {} requires Java {}+, but Snip could not prepare a compatible runtime: {}",
                                launch.version,
                                required,
                                err
                            ),
                        ));
                    }
                };
            }
        }

        if which::which(&launch_program).is_err() && !Path::new(&launch_program).exists() {
            append_instance_log(
                &instance_root,
                &format!("Launch failed: program not found {}", launch_program),
            );
            return Err((
                launch.instance_id.clone(),
                anyhow::anyhow!(
                    "Launch program not found on PATH: {}",
                    launch_program
                ),
            ));
        }
        if launch_program == "flatpak" && !flatpak_target_installed(&launch_args) {
            append_instance_log(
                &instance_root,
                "Launch failed: flatpak target app is not installed",
            );
            return Err((
                launch.instance_id.clone(),
                anyhow::anyhow!(
                    "Flatpak target app is not installed for launch args {:?}",
                    launch_args
                ),
            ));
        }
        if let Some(missing_jar) = missing_jar_from_args(path, &launch_args) {
            append_instance_log(
                &instance_root,
                &format!("Launch failed: missing jar {}", missing_jar.display()),
            );
            return Err((
                launch.instance_id.clone(),
                anyhow::anyhow!(
                    "Jar file not found for launch: {}",
                    missing_jar.display()
                ),
            ));
        }

        let mut command = Command::new(&launch_program);
        command
            .args(&launch_args)
            .args(&launch.extra_args)
            .current_dir(&launch_cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());

        command.env("SNIP_INSTANCE_ID", &launch.instance_id);
        command.env("SNIP_INSTANCE_NAME", &launch.instance_name);
        if launch.headless {
            command.env("SNIP_HEADLESS", "1");
        }
        if let Some(account) = &launch.account_name {
            command.env("SNIP_ACCOUNT_NAME", account);
        }
        if let Some(proxy_endpoint) = &launch.proxy_endpoint {
            command.env("HTTP_PROXY", proxy_endpoint);
            command.env("HTTPS_PROXY", proxy_endpoint);
            command.env("ALL_PROXY", proxy_endpoint);
        }

        let mut child = command.spawn().map_err(|err| {
            (
                launch.instance_id.clone(),
                anyhow::anyhow!(
                    "Failed to spawn '{}' for instance '{}': {}",
                    launch_program,
                    launch.instance_name,
                    err
                ),
            )
        })?;
        let pid = child.id().unwrap_or_default();
        println!("  Spawned process PID: {pid}");
        append_instance_log(&instance_root, &format!("Process spawned PID {}", pid));
        let _ = Self::update_instance_runtime_state_in_config(
            &launch.config_path,
            &launch.instance_id,
            crate::model::InstanceStatus::Running,
            if pid == 0 { None } else { Some(pid) },
        )
        .await;

        match timeout(TokioDuration::from_secs(3), child.wait()).await {
            Ok(Ok(status)) => {
                if !status.success() {
                    append_instance_log(
                        &instance_root,
                        &format!("Launch failed: process exited quickly with {}", status),
                    );
                    return Err((
                        launch.instance_id.clone(),
                        anyhow::anyhow!(
                            "Process exited immediately with non-zero status: {}",
                            status
                        ),
                    ));
                }
                let _ = Self::update_instance_runtime_state_in_config(
                    &launch.config_path,
                    &launch.instance_id,
                    crate::model::InstanceStatus::Stopped,
                    None,
                )
                .await;
            }
            Ok(Err(err)) => {
                append_instance_log(
                    &instance_root,
                    &format!("Launch wait failed: {}", err),
                );
                return Err((
                    launch.instance_id.clone(),
                    anyhow::anyhow!("Failed while waiting for process: {err}"),
                ));
            }
            Err(_) => {
                append_instance_log(&instance_root, "Process still running after startup timeout");
                let config_path = launch.config_path.clone();
                let instance_id = launch.instance_id.clone();
                tokio::spawn(async move {
                    let _ = child.wait().await;
                    let _ = Self::update_instance_runtime_state_in_config(
                        &config_path,
                        &instance_id,
                        crate::model::InstanceStatus::Stopped,
                        None,
                    )
                    .await;
                });
            }
        }

        Ok(())
    }

    async fn update_instance_runtime_state_in_config(
        config_path: &str,
        instance_id: &str,
        status: crate::model::InstanceStatus,
        running_pid: Option<u32>,
    ) -> Result<()> {
        let path = PathBuf::from(config_path);
        let mut config = crate::config::load_config(&path).await?;
        if let Some(instance) = config.find_instance_mut(instance_id) {
            instance.status = status;
            instance.running_pid = running_pid;
        }
        crate::config::save_config(&path, &config).await?;
        Ok(())
    }
}

async fn latest_fabric_loader_version(mc_version: &str) -> Result<String> {
    #[derive(serde::Deserialize)]
    struct FabricLoaderVersion {
        version: String,
    }
    #[derive(serde::Deserialize)]
    struct FabricEntry {
        loader: FabricLoaderVersion,
    }

    let url = format!(
        "https://meta.fabricmc.net/v2/versions/loader/{}",
        mc_version.trim()
    );
    let entries = reqwest::Client::new()
        .get(url)
        .send()
        .await
        .context("Failed to query Fabric loader metadata")?
        .error_for_status()
        .context("Fabric metadata endpoint returned error")?
        .json::<Vec<FabricEntry>>()
        .await
        .context("Failed to parse Fabric loader metadata")?;

    let first = entries
        .first()
        .context("No Fabric loader found for the selected Minecraft version")?;
    Ok(first.loader.version.clone())
}

async fn latest_minecraft_release_version() -> Result<String> {
    #[derive(serde::Deserialize)]
    struct LatestEntry {
        release: String,
    }
    #[derive(serde::Deserialize)]
    struct Manifest {
        latest: LatestEntry,
    }

    let manifest = reqwest::Client::new()
        .get("https://piston-meta.mojang.com/mc/game/version_manifest_v2.json")
        .send()
        .await
        .context("Failed to query Minecraft version manifest")?
        .error_for_status()
        .context("Minecraft version manifest returned error")?
        .json::<Manifest>()
        .await
        .context("Failed to parse Minecraft version manifest")?;
    Ok(manifest.latest.release)
}

fn snip_data_root() -> Result<PathBuf> {
    let home = std::env::var("HOME").context("HOME is not set; cannot derive Prism instance path")?;
    Ok(Path::new(&home).join(".local").join("share").join("sniplauncher"))
}

fn snip_instances_root() -> Result<PathBuf> {
    Ok(snip_data_root()?.join("instances"))
}

fn sanitize_instance_dir_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
            out.push(ch);
        } else if ch.is_whitespace() {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "new-instance".to_string()
    } else {
        trimmed.to_string()
    }
}

fn effective_launch_command(instance: &Instance) -> Result<(String, Vec<String>)> {
    Ok((instance.launch_program.clone(), instance.launch_args.clone()))
}

fn looks_like_java_jar_launch(program: &str, args: &[String]) -> bool {
    program == "java" && args.iter().any(|arg| arg == "-jar")
}

fn is_java_program(program: &str) -> bool {
    let lower = program.to_ascii_lowercase();
    lower == "java" || lower.ends_with("/java")
}

fn sanitize_java_args_for_runtime(java_program: &str, args: &mut Vec<String>, instance_root: &Path) {
    let Some(major) = detect_java_major_version(java_program) else {
        append_instance_log(
            instance_root,
            "Could not detect Java major version; skipping JVM compatibility filter.",
        );
        return;
    };

    // This flag is present in newer Mojang metadata and is not recognized by older JREs.
    // Remove it automatically so launch doesn't hard-fail on Java < 23.
    if major < 23 {
        let before = args.len();
        args.retain(|arg| arg != "--sun-misc-unsafe-memory-access=allow");
        if args.len() != before {
            append_instance_log(
                instance_root,
                &format!(
                    "Removed unsupported JVM arg for Java {}: --sun-misc-unsafe-memory-access=allow",
                    major
                ),
            );
        }
    }
}

fn detect_java_major_version(java_program: &str) -> Option<u32> {
    let output = StdCommand::new(java_program).arg("-version").output().ok()?;
    let mut combined = String::new();
    combined.push_str(&String::from_utf8_lossy(&output.stdout));
    combined.push('\n');
    combined.push_str(&String::from_utf8_lossy(&output.stderr));

    // Typical lines:
    // - openjdk version "21.0.7" ...
    // - java version "1.8.0_412"
    // - openjdk version "23" ...
    let quote_start = combined.find('"')?;
    let rest = &combined[(quote_start + 1)..];
    let quote_end = rest.find('"')?;
    let raw = &rest[..quote_end];

    if let Some(stripped) = raw.strip_prefix("1.") {
        let major = stripped.split('.').next()?.parse::<u32>().ok()?;
        return Some(major);
    }
    raw.split('.').next()?.parse::<u32>().ok()
}

fn find_compatible_java_runtime(required_major: u32, preferred_program: &str) -> Option<(String, u32)> {
    let candidates = collect_java_runtime_candidates(preferred_program);
    let mut best: Option<(String, u32)> = None;
    for candidate in candidates {
        let Some(major) = detect_java_major_version(&candidate) else {
            continue;
        };
        if major < required_major {
            continue;
        }
        match &best {
            Some((_, best_major)) if *best_major >= major => {}
            _ => best = Some((candidate, major)),
        }
    }
    best
}

fn collect_java_runtime_candidates(preferred_program: &str) -> Vec<String> {
    let mut ordered = Vec::new();
    let mut seen = HashSet::new();

    let mut push_candidate = |value: String| {
        if value.trim().is_empty() {
            return;
        }
        if seen.insert(value.clone()) {
            ordered.push(value);
        }
    };

    push_candidate(preferred_program.to_string());
    push_candidate("java".to_string());

    for major in (8..=30).rev() {
        push_candidate(format!("java{}", major));
        push_candidate(format!("jdk-{}", major));
    }

    if let Ok(java_home) = std::env::var("JAVA_HOME") {
        push_candidate(Path::new(&java_home).join("bin").join("java").to_string_lossy().to_string());
    }
    if let Ok(home) = std::env::var("HOME") {
        push_candidate(
            Path::new(&home)
                .join(".sdkman")
                .join("candidates")
                .join("java")
                .join("current")
                .join("bin")
                .join("java")
                .to_string_lossy()
                .to_string(),
        );
    }

    for root in ["/usr/lib/jvm", "/usr/java", "/opt/java"] {
        let root_path = Path::new(root);
        let Ok(entries) = std::fs::read_dir(root_path) else {
            continue;
        };
        for entry in entries.flatten() {
            push_candidate(entry.path().join("bin").join("java").to_string_lossy().to_string());
        }
    }

    ordered
}

async fn ensure_compatible_java_runtime(
    required_major: u32,
    preferred_program: &str,
    instance_root: &Path,
) -> Result<String> {
    if let Some((candidate, major)) = find_compatible_java_runtime(required_major, preferred_program) {
        append_instance_log(
            instance_root,
            &format!(
                "Using Java {} runtime for launch: {}",
                major, candidate
            ),
        );
        return Ok(candidate);
    }

    append_instance_log(
        instance_root,
        &format!(
            "No installed Java {}+ found. Downloading managed runtime...",
            required_major
        ),
    );
    let managed = install_managed_java_runtime(required_major, instance_root).await?;
    let detected_major = detect_java_major_version(&managed).unwrap_or_default();
    if detected_major < required_major {
        anyhow::bail!(
            "Downloaded Java runtime at '{}' is version {}, but {} is required",
            managed,
            detected_major,
            required_major
        );
    }
    append_instance_log(
        instance_root,
        &format!(
            "Managed Java runtime ready: {} (Java {})",
            managed, detected_major
        ),
    );
    Ok(managed)
}

async fn install_managed_java_runtime(required_major: u32, instance_root: &Path) -> Result<String> {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "aarch64",
        other => {
            anyhow::bail!("Unsupported architecture for managed Java install: {other}");
        }
    };
    let os = match std::env::consts::OS {
        "linux" => "linux",
        other => {
            anyhow::bail!("Managed Java auto-install currently supports Linux only (detected {other})");
        }
    };

    let install_root = snip_data_root()?.join("java");
    std::fs::create_dir_all(&install_root)
        .with_context(|| format!("Failed to create {}", install_root.display()))?;

    let target_dir = install_root.join(format!("jdk-{}", required_major));
    let target_java = target_dir.join("bin").join("java");
    if target_java.exists() {
        return Ok(target_java.to_string_lossy().to_string());
    }

    let tmp_archive = install_root.join(format!("jdk-{}.tar.gz", required_major));
    let download_url = format!(
        "https://api.adoptium.net/v3/binary/latest/{}/ga/{}/{}/jdk/hotspot/normal/eclipse",
        required_major, os, arch
    );
    append_instance_log(
        instance_root,
        &format!("Downloading Java runtime from {}", download_url),
    );

    let bytes = reqwest::Client::new()
        .get(&download_url)
        .send()
        .await
        .with_context(|| format!("Failed to request managed Java runtime {}", download_url))?
        .error_for_status()
        .with_context(|| format!("Managed Java download request failed for {}", download_url))?
        .bytes()
        .await
        .context("Failed to read managed Java archive bytes")?;
    tokio::fs::write(&tmp_archive, &bytes)
        .await
        .with_context(|| format!("Failed to write {}", tmp_archive.display()))?;

    let extract_root = install_root.join(format!(".extract-jdk-{}", required_major));
    if extract_root.exists() {
        std::fs::remove_dir_all(&extract_root)
            .with_context(|| format!("Failed to clean {}", extract_root.display()))?;
    }
    std::fs::create_dir_all(&extract_root)
        .with_context(|| format!("Failed to create {}", extract_root.display()))?;
    append_instance_log(instance_root, "Extracting managed Java archive.");

    let archive_path = tmp_archive.clone();
    let extract_path = extract_root.clone();
    tokio::task::spawn_blocking(move || -> Result<()> {
        let file = std::fs::File::open(&archive_path)
            .with_context(|| format!("Failed to open {}", archive_path.display()))?;
        let decoder = flate2::read::GzDecoder::new(file);
        let mut archive = tar::Archive::new(decoder);
        archive
            .unpack(&extract_path)
            .with_context(|| format!("Failed to extract archive into {}", extract_path.display()))?;
        Ok(())
    })
    .await
    .context("Java extraction task failed to join")??;

    let extracted_java = find_java_in_tree(&extract_root)
        .with_context(|| format!("Could not find java binary in {}", extract_root.display()))?;

    if target_dir.exists() {
        std::fs::remove_dir_all(&target_dir)
            .with_context(|| format!("Failed to replace {}", target_dir.display()))?;
    }
    std::fs::create_dir_all(&target_dir)
        .with_context(|| format!("Failed to create {}", target_dir.display()))?;
    let source_root = extracted_java
        .parent()
        .and_then(Path::parent)
        .context("Extracted java binary path was malformed")?
        .to_path_buf();

    let source_root_clone = source_root.clone();
    let target_dir_clone = target_dir.clone();
    tokio::task::spawn_blocking(move || copy_dir_recursive(&source_root_clone, &target_dir_clone))
        .await
        .context("Managed Java copy task failed to join")??;

    let _ = tokio::fs::remove_file(&tmp_archive).await;
    let _ = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(&extract_root)).await;

    let installed_java = target_java.to_string_lossy().to_string();
    Ok(installed_java)
}

fn find_java_in_tree(root: &Path) -> Result<PathBuf> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(current) = stack.pop() {
        let entries = std::fs::read_dir(&current)
            .with_context(|| format!("Failed to read {}", current.display()))?;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if path.file_name().and_then(|n| n.to_str()) == Some("java") {
                return Ok(path);
            }
        }
    }
    anyhow::bail!("No java binary found under {}", root.display())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir_all(dst).with_context(|| format!("Failed to create {}", dst.display()))?;
    let entries =
        std::fs::read_dir(src).with_context(|| format!("Failed to read {}", src.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let target = dst.join(entry.file_name());
        if path.is_dir() {
            copy_dir_recursive(&path, &target)?;
        } else {
            std::fs::copy(&path, &target).with_context(|| {
                format!("Failed to copy {} -> {}", path.display(), target.display())
            })?;
            let metadata = std::fs::metadata(&path)
                .with_context(|| format!("Failed to stat {}", path.display()))?;
            std::fs::set_permissions(&target, metadata.permissions()).with_context(|| {
                format!("Failed to set permissions on {}", target.display())
            })?;
        }
    }
    Ok(())
}

fn is_prism_backend_command(program: &str, args: &[String]) -> bool {
    if matches!(program, "prismlauncher" | "PrismLauncher" | "prism-launcher") {
        return true;
    }
    program == "flatpak"
        && args.first().map(String::as_str) == Some("run")
        && args
            .iter()
            .any(|arg| arg == "org.prismlauncher.PrismLauncher")
}

fn missing_jar_from_args(base_dir: &Path, args: &[String]) -> Option<PathBuf> {
    for (idx, arg) in args.iter().enumerate() {
        if arg == "-jar" {
            let jar = args.get(idx + 1)?;
            let jar_path = base_dir.join(jar);
            if !jar_path.exists() {
                return Some(jar_path);
            }
            return None;
        }
    }
    None
}

fn append_instance_log(instance_root: &Path, message: &str) {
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
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    let _ = writeln!(file, "[{}] {}", timestamp, message);
}

fn flatpak_app_is_installed(app_id: &str) -> bool {
    std::process::Command::new("flatpak")
        .arg("info")
        .arg(app_id)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn flatpak_target_installed(args: &[String]) -> bool {
    if args.len() < 2 {
        return false;
    }
    if args[0] != "run" {
        return true;
    }
    flatpak_app_is_installed(&args[1])
}

fn current_unix_timestamp() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}
