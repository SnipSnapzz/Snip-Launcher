use crate::model::{Account, Instance, ProxyConfig};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tokio::fs;

#[derive(Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub instances: Vec<Instance>,
    pub accounts: Vec<Account>,
    pub proxies: Vec<ProxyConfig>,
    pub default_headless: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            instances: vec![],
            accounts: vec![],
            proxies: vec![ProxyConfig::default()],
            default_headless: false,
        }
    }
}

impl AppConfig {
    pub fn find_instance(&self, id: &str) -> Option<&Instance> {
        self.instances.iter().find(|instance| instance.id == id)
    }

    pub fn find_instance_mut(&mut self, id: &str) -> Option<&mut Instance> {
        self.instances.iter_mut().find(|instance| instance.id == id)
    }

    pub fn find_account(&self, id: &str) -> Option<&Account> {
        self.accounts.iter().find(|account| account.id == id)
    }

    pub fn find_proxy(&self, id: &str) -> Option<&ProxyConfig> {
        self.proxies.iter().find(|proxy| proxy.id == id)
    }
}

pub async fn load_config(path: &Path) -> Result<AppConfig> {
    let content = fs::read_to_string(path)
        .await
        .with_context(|| format!("Failed to read config file {}", path.display()))?;
    let config = serde_json::from_str(&content).context("Failed to parse config JSON")?;
    Ok(config)
}

pub async fn save_config(path: &Path, config: &AppConfig) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .await
            .with_context(|| format!("Failed to create config directory {}", parent.display()))?;
    }
    let json = serde_json::to_string_pretty(config).context("Failed to serialize config")?;
    fs::write(path, json)
        .await
        .with_context(|| format!("Failed to write config file {}", path.display()))
}

pub async fn ensure_config(path: &Path) -> Result<AppConfig> {
    if !path.exists() {
        let config = sanitize_config(AppConfig::default());
        save_config(path, &config).await?;
        return Ok(config);
    }
    let loaded = load_config(path).await?;
    let sanitized = sanitize_config(loaded);
    save_config(path, &sanitized).await?;
    Ok(sanitized)
}

fn sanitize_config(mut config: AppConfig) -> AppConfig {
    // Keep headless behavior per-instance only.
    config.default_headless = false;

    // Remove placeholder seeded instance.
    config.instances.retain(|instance| {
        !(instance.name == "Example Instance"
            && instance.version == "1.20"
            && instance.path == "./instances/example")
    });

    // Remove placeholder seeded account so account list behaves like Prism-style clean installs.
    config.accounts.retain(|account| {
        !(account.name == "ExampleAccount"
            && account.provider == "Microsoft"
            && account.auth_token.is_none()
            && account.refresh_token.is_none()
            && account.msa_access_token.is_none()
            && account.profile_id.is_none()
            && account.user_hash.is_none())
    });

    // Clear dangling account/proxy assignments to keep data tidy.
    let account_ids = config
        .accounts
        .iter()
        .map(|account| account.id.clone())
        .collect::<std::collections::HashSet<_>>();
    let proxy_ids = config
        .proxies
        .iter()
        .map(|proxy| proxy.id.clone())
        .collect::<std::collections::HashSet<_>>();
    for instance in &mut config.instances {
        if matches!(instance.status, crate::model::InstanceStatus::Running)
            && !process_is_alive(instance.running_pid)
        {
            instance.status = crate::model::InstanceStatus::Stopped;
            instance.running_pid = None;
        }
        if let Some(account_id) = &instance.assigned_account {
            if !account_ids.contains(account_id) {
                instance.assigned_account = None;
            }
        }
        if let Some(proxy_id) = &instance.proxy_id {
            if !proxy_ids.contains(proxy_id) {
                instance.proxy_id = None;
            }
        }
    }

    config
}

fn process_is_alive(pid: Option<u32>) -> bool {
    let Some(pid) = pid else {
        return false;
    };
    #[cfg(target_os = "linux")]
    {
        return Path::new("/proc").join(pid.to_string()).exists();
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        false
    }
}

pub fn default_config_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    Path::new(&home)
        .join(".local")
        .join("share")
        .join("sniplauncher")
        .join("snip-launcher-config.json")
}
