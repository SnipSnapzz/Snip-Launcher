use anyhow::{Context, Result};
use serde::Serialize;
use std::path::{Path, PathBuf};
use tokio::fs;

#[derive(Debug, Clone)]
pub struct CreatePrismInstanceRequest {
    pub name: String,
    pub version: String,
    pub target_dir: PathBuf,
    pub icon_key: String,
    pub loader_uid: Option<String>,
    pub loader_version: Option<String>,
    pub java_path: Option<String>,
}

#[derive(Debug, Serialize)]
struct ComponentRecord {
    uid: String,
    version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    important: Option<bool>,
}

#[derive(Debug, Serialize)]
struct PackProfile {
    #[serde(rename = "formatVersion")]
    format_version: i32,
    components: Vec<ComponentRecord>,
}

pub async fn create_prism_instance(request: &CreatePrismInstanceRequest) -> Result<()> {
    ensure_empty_dir(&request.target_dir).await?;
    fs::create_dir_all(request.target_dir.join("minecraft"))
        .await
        .with_context(|| format!("Failed to create minecraft dir at {}", request.target_dir.display()))?;

    fs::write(request.target_dir.join(".packignore"), "")
        .await
        .with_context(|| format!("Failed to create .packignore in {}", request.target_dir.display()))?;

    let cfg = build_instance_cfg(request);
    fs::write(request.target_dir.join("instance.cfg"), cfg)
        .await
        .with_context(|| format!("Failed to write instance.cfg in {}", request.target_dir.display()))?;

    let mut components = vec![ComponentRecord {
        uid: "net.minecraft".to_string(),
        version: request.version.clone(),
        important: Some(true),
    }];
    if let (Some(uid), Some(version)) = (&request.loader_uid, &request.loader_version) {
        components.push(ComponentRecord {
            uid: uid.clone(),
            version: version.clone(),
            important: None,
        });
    }
    let profile = PackProfile {
        format_version: 1,
        components,
    };
    let profile_json = serde_json::to_string_pretty(&profile).context("Failed to serialize mmc-pack.json")?;
    fs::write(request.target_dir.join("mmc-pack.json"), profile_json)
        .await
        .with_context(|| format!("Failed to write mmc-pack.json in {}", request.target_dir.display()))?;

    Ok(())
}

async fn ensure_empty_dir(path: &Path) -> Result<()> {
    if path.exists() {
        anyhow::bail!("Target instance directory already exists: {}", path.display());
    }
    fs::create_dir_all(path)
        .await
        .with_context(|| format!("Failed to create instance directory {}", path.display()))?;
    Ok(())
}

fn build_instance_cfg(request: &CreatePrismInstanceRequest) -> String {
    let java_path = request.java_path.clone().unwrap_or_default();
    format!(
        "[General]
AutomaticJava=true
ConfigVersion=1.3
InstanceType=OneSix
JavaPath={}
LogPrePostOutput=true
ManagedPack=false
OverrideJavaLocation={}
UseAccountForInstance=false
iconKey={}
name={}
notes=
",
        java_path,
        (!java_path.is_empty()).to_string(),
        request.icon_key,
        request.name
    )
}
