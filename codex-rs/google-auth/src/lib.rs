//! Google Cloud application default credentials for Vertex AI: the credentials file
//! `GOOGLE_APPLICATION_CREDENTIALS` names (else gcloud's own), or the metadata server when the user
//! opts in, turned into request headers by Google's own auth library.

use std::path::PathBuf;

use google_cloud_auth::credentials::Builder;
use google_cloud_auth::credentials::CacheableResource;
use google_cloud_auth::credentials::Credentials;
use http::HeaderMap;
use serde_json::Map;
use serde_json::Value;
use tokio::sync::OnceCell;

/// The scope Vertex AI requests take.
pub const CLOUD_PLATFORM_SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";
/// The credential a provider served through Vertex has when the machine holds ADC.
pub const VERTEX_CREDENTIALS_MARKER: &str = "gcp-vertex-credentials";
const ADC_FILE_MAX_BYTES: u64 = 1024 * 1024;

fn env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// The ADC file to read: `GOOGLE_APPLICATION_CREDENTIALS`, else gcloud's default.
pub fn adc_path() -> Option<PathBuf> {
    if let Some(explicit) = env("GOOGLE_APPLICATION_CREDENTIALS") {
        return Some(PathBuf::from(explicit));
    }
    if cfg!(windows) {
        let app_data = env("APPDATA").map(PathBuf::from).or_else(|| {
            env("USERPROFILE").map(|home| PathBuf::from(home).join("AppData").join("Roaming"))
        })?;
        return Some(
            app_data
                .join("gcloud")
                .join("application_default_credentials.json"),
        );
    }
    let home = env("HOME")?;
    Some(
        PathBuf::from(home)
            .join(".config")
            .join("gcloud")
            .join("application_default_credentials.json"),
    )
}

/// The ADC file's contents, when it is a JSON object of reasonable size.
pub fn read_adc() -> Option<Map<String, Value>> {
    let path = adc_path()?;
    let metadata = std::fs::metadata(&path).ok()?;
    if !metadata.is_file() || metadata.len() > ADC_FILE_MAX_BYTES {
        return None;
    }
    match serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()? {
        Value::Object(object) => Some(object),
        _ => None,
    }
}

/// Whether the user opted into the metadata server's credentials
/// (`ANTHROPIC_VERTEX_USE_GCP_METADATA`).
pub fn metadata_server_opt_in() -> bool {
    env("ANTHROPIC_VERTEX_USE_GCP_METADATA")
        .is_some_and(|value| value == "1" || value.eq_ignore_ascii_case("true"))
}

/// Whether this machine holds Google application default credentials.
pub fn adc_available() -> bool {
    metadata_server_opt_in() || read_adc().is_some()
}

/// The project the ADC file names (`project_id`, else `quota_project_id`).
pub fn adc_project_id() -> Option<String> {
    let adc = read_adc()?;
    ["project_id", "quota_project_id"].iter().find_map(|key| {
        adc.get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    })
}

static CREDENTIALS: OnceCell<Credentials> = OnceCell::const_new();

/// The request headers for the machine's credentials: the bearer token, refreshed as it
/// expires, and the quota project when there is one.
pub async fn auth_headers() -> Result<HeaderMap, String> {
    let credentials = CREDENTIALS
        .get_or_try_init(|| async {
            Builder::default()
                .with_scopes([CLOUD_PLATFORM_SCOPE])
                .build()
                .map_err(|error| format!("Google Cloud credentials are unavailable: {error}"))
        })
        .await?;
    match credentials
        .headers(http::Extensions::new())
        .await
        .map_err(|error| format!("Google Cloud credentials could not sign the request: {error}"))?
    {
        CacheableResource::New { data, .. } => Ok(data),
        CacheableResource::NotModified => {
            Err("Google Cloud credentials returned no headers".to_string())
        }
    }
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
