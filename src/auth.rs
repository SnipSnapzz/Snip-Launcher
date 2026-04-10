use anyhow::{Context, Result};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use tokio::time::{Duration, Instant, sleep};

const DEVICE_CODE_URL: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0/devicecode";
const TOKEN_URL: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0/token";
const XBOX_USER_URL: &str = "https://user.auth.xboxlive.com/user/authenticate";
const XSTS_URL: &str = "https://xsts.auth.xboxlive.com/xsts/authorize";
const LAUNCHER_LOGIN_URL: &str = "https://api.minecraftservices.com/launcher/login";
const PROFILE_URL: &str = "https://api.minecraftservices.com/minecraft/profile";
const ENTITLEMENTS_URL: &str = "https://api.minecraftservices.com/entitlements/license";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginAccountData {
    pub profile_name: String,
    pub profile_id: Option<String>,
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub msa_access_token: String,
    pub token_expires_in: i64,
    pub user_hash: String,
    pub owns_minecraft: bool,
}

#[derive(Debug, Deserialize)]
struct DeviceCodeResponse {
    device_code: String,
    user_code: String,
    verification_uri: String,
    verification_uri_complete: Option<String>,
    expires_in: u64,
    interval: Option<u64>,
    #[allow(dead_code)]
    message: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TokenPollResponse {
    access_token: Option<String>,
    refresh_token: Option<String>,
    expires_in: Option<i64>,
    error: Option<String>,
    error_description: Option<String>,
}

#[derive(Debug, Deserialize)]
struct XboxTokenResponse {
    #[serde(rename = "Token")]
    token: String,
    #[serde(rename = "DisplayClaims")]
    display_claims: XboxDisplayClaims,
}

#[derive(Debug, Deserialize)]
struct XboxDisplayClaims {
    xui: Vec<HashMap<String, String>>,
}

#[derive(Debug, Deserialize)]
struct LauncherLoginResponse {
    access_token: String,
    expires_in: i64,
}

#[derive(Debug, Deserialize)]
struct MinecraftProfileResponse {
    id: String,
    name: String,
}

#[derive(Debug, Deserialize)]
struct EntitlementsResponse {
    items: Vec<EntitlementItem>,
}

#[derive(Debug, Deserialize)]
struct EntitlementItem {
    name: String,
}

pub async fn prism_device_code_login(client_id: &str, open_browser: bool) -> Result<LoginAccountData> {
    let client = Client::builder()
        .user_agent("snip-launcher/0.1.0")
        .build()
        .context("Failed to build HTTP client")?;

    let device = client
        .post(DEVICE_CODE_URL)
        .form(&[
            ("client_id", client_id),
            ("scope", "XboxLive.SignIn XboxLive.offline_access"),
        ])
        .send()
        .await
        .context("Failed to request Microsoft device code")?
        .error_for_status()
        .context("Microsoft device-code request failed")?
        .json::<DeviceCodeResponse>()
        .await
        .context("Failed to parse Microsoft device-code response")?;

    println!("Microsoft login required:");
    println!("  URL: {}", device.verification_uri);
    println!("  Code: {}", device.user_code);
    if open_browser {
        let login_url = device
            .verification_uri_complete
            .as_deref()
            .unwrap_or(device.verification_uri.as_str());
        let _ = webbrowser::open(login_url);
    }

    let mut interval_secs = device.interval.unwrap_or(5);
    let deadline = Instant::now() + Duration::from_secs(device.expires_in.max(10));
    let (msa_access_token, refresh_token, msa_expires_in) = loop {
        if Instant::now() > deadline {
            anyhow::bail!("Microsoft login timed out before authorization was completed");
        }

        let token_poll = client
            .post(TOKEN_URL)
            .form(&[
                ("client_id", client_id),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("device_code", device.device_code.as_str()),
            ])
            .send()
            .await
            .context("Failed to poll Microsoft token endpoint")?
            .json::<TokenPollResponse>()
            .await
            .context("Failed to parse Microsoft token response")?;

        if let Some(access_token) = token_poll.access_token {
            break (
                access_token,
                token_poll.refresh_token,
                token_poll.expires_in.unwrap_or(0),
            );
        }

        match token_poll.error.as_deref() {
            Some("authorization_pending") => {
                sleep(Duration::from_secs(interval_secs)).await;
            }
            Some("slow_down") => {
                interval_secs += 5;
                sleep(Duration::from_secs(interval_secs)).await;
            }
            Some(other) => {
                let detail = token_poll.error_description.unwrap_or_default();
                anyhow::bail!("Microsoft authorization failed: {other} {detail}");
            }
            None => anyhow::bail!("Microsoft token polling returned no token and no error"),
        }
    };

    let xbox_user = client
        .post(XBOX_USER_URL)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .header("x-xbl-contract-version", "1")
        .json(&serde_json::json!({
            "Properties": {
                "AuthMethod": "RPS",
                "SiteName": "user.auth.xboxlive.com",
                "RpsTicket": format!("d={}", msa_access_token),
            },
            "RelyingParty": "http://auth.xboxlive.com",
            "TokenType": "JWT"
        }))
        .send()
        .await
        .context("Failed to authenticate Xbox user")?
        .error_for_status()
        .context("Xbox user authentication failed")?
        .json::<XboxTokenResponse>()
        .await
        .context("Failed to parse Xbox user response")?;

    let user_hash = xbox_user
        .display_claims
        .xui
        .iter()
        .find_map(|claims| claims.get("uhs").cloned())
        .context("Xbox response did not include user hash (uhs)")?;

    let xsts = client
        .post(XSTS_URL)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .header("x-xbl-contract-version", "1")
        .json(&serde_json::json!({
            "Properties": {
                "SandboxId": "RETAIL",
                "UserTokens": [xbox_user.token]
            },
            "RelyingParty": "rp://api.minecraftservices.com/",
            "TokenType": "JWT"
        }))
        .send()
        .await
        .context("Failed to request XSTS authorization")?
        .error_for_status()
        .context("XSTS authorization failed")?
        .json::<XboxTokenResponse>()
        .await
        .context("Failed to parse XSTS response")?;

    let launcher = client
        .post(LAUNCHER_LOGIN_URL)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .json(&serde_json::json!({
            "xtoken": format!("XBL3.0 x={};{}", user_hash, xsts.token),
            "platform": "PC_LAUNCHER"
        }))
        .send()
        .await
        .context("Failed to request Minecraft launcher token")?
        .error_for_status()
        .context("Minecraft launcher token request failed")?
        .json::<LauncherLoginResponse>()
        .await
        .context("Failed to parse Minecraft launcher token response")?;

    let profile_response = client
        .get(PROFILE_URL)
        .bearer_auth(&launcher.access_token)
        .send()
        .await
        .context("Failed to request Minecraft profile")?;
    let profile = if profile_response.status().is_success() {
        Some(
            profile_response
                .json::<MinecraftProfileResponse>()
                .await
                .context("Failed to parse Minecraft profile response")?,
        )
    } else {
        None
    };

    let entitlements = client
        .get(ENTITLEMENTS_URL)
        .bearer_auth(&launcher.access_token)
        .send()
        .await
        .context("Failed to request Minecraft entitlements")?
        .error_for_status()
        .context("Minecraft entitlements request failed")?
        .json::<EntitlementsResponse>()
        .await
        .context("Failed to parse Minecraft entitlements response")?;

    let owns_minecraft = entitlements
        .items
        .iter()
        .any(|item| item.name == "product_minecraft");

    Ok(LoginAccountData {
        profile_name: profile
            .as_ref()
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "Microsoft Account".to_string()),
        profile_id: profile.map(|p| p.id),
        access_token: launcher.access_token,
        refresh_token,
        msa_access_token,
        token_expires_in: launcher.expires_in.max(msa_expires_in),
        user_hash,
        owns_minecraft,
    })
}
