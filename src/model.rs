use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum InstanceStatus {
    Ready,
    Running,
    Stopped,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyConfig {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
    pub enabled: bool,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            name: "default".to_string(),
            host: "127.0.0.1".to_string(),
            port: 8080,
            username: None,
            password: None,
            enabled: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    pub name: String,
    pub provider: String,
    pub auth_token: Option<String>,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub msa_access_token: Option<String>,
    #[serde(default)]
    pub profile_id: Option<String>,
    #[serde(default)]
    pub user_hash: Option<String>,
    #[serde(default)]
    pub owns_minecraft: bool,
    #[serde(default)]
    pub token_expires_in: Option<i64>,
}

impl Account {
    pub fn new(name: impl Into<String>, provider: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            name: name.into(),
            provider: provider.into(),
            auth_token: None,
            refresh_token: None,
            msa_access_token: None,
            profile_id: None,
            user_hash: None,
            owns_minecraft: false,
            token_expires_in: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Instance {
    pub id: String,
    pub name: String,
    pub version: String,
    pub status: InstanceStatus,
    pub assigned_account: Option<String>,
    pub proxy_id: Option<String>,
    pub headless: bool,
    pub path: String,
    #[serde(default = "default_launch_program")]
    pub launch_program: String,
    #[serde(default = "default_launch_args")]
    pub launch_args: Vec<String>,
    #[serde(default)]
    pub icon_key: Option<String>,
    #[serde(default)]
    pub loader_uid: Option<String>,
    #[serde(default)]
    pub loader_version: Option<String>,
    #[serde(default)]
    pub running_pid: Option<u32>,
    pub last_launch: Option<i64>,
    pub notes: Option<String>,
}

impl Instance {
    pub fn new(
        name: impl Into<String>,
        version: impl Into<String>,
        path: impl Into<String>,
    ) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            name: name.into(),
            version: version.into(),
            status: InstanceStatus::Ready,
            assigned_account: None,
            proxy_id: None,
            headless: false,
            path: path.into(),
            launch_program: default_launch_program(),
            launch_args: default_launch_args(),
            icon_key: Some("default".to_string()),
            loader_uid: None,
            loader_version: None,
            running_pid: None,
            last_launch: None,
            notes: None,
        }
    }

    pub fn assign_account(&mut self, account_id: Option<String>) {
        self.assigned_account = account_id;
    }

    pub fn assign_proxy(&mut self, proxy_id: Option<String>) {
        self.proxy_id = proxy_id;
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LaunchRequest {
    pub instance_id: String,
    pub account_id: Option<String>,
    pub headless: bool,
    pub proxy_id: Option<String>,
    pub extra_args: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedLaunch {
    pub instance_id: String,
    pub instance_name: String,
    pub version: String,
    pub path: String,
    pub config_path: String,
    pub loader_uid: Option<String>,
    pub loader_version: Option<String>,
    pub account_id: Option<String>,
    pub account_name: Option<String>,
    pub account_uuid: Option<String>,
    pub account_access_token: Option<String>,
    pub proxy_id: Option<String>,
    pub proxy_name: Option<String>,
    pub proxy_endpoint: Option<String>,
    pub headless: bool,
    pub launch_program: String,
    pub launch_args: Vec<String>,
    pub extra_args: Vec<String>,
}

fn default_launch_program() -> String {
    "java".to_string()
}

fn default_launch_args() -> Vec<String> {
    vec![
        "-Xmx2G".to_string(),
        "-jar".to_string(),
        "client.jar".to_string(),
    ]
}
