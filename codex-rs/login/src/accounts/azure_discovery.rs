//! Signing the Azure CLI in and finding the user's Foundry resources.

use std::io;
use std::process::Stdio;
use std::time::Duration;

use serde::Deserialize;
use tokio::io::AsyncBufReadExt;
use tokio::io::AsyncRead;
use tokio::io::BufReader;
use tokio::process::Child;
use tokio::process::Command;
use tokio::sync::mpsc;

use super::azure_cli::az_program;
use super::azure_cli::run_az;

/// Entra device codes last 15 minutes; az gets five more to finish.
const AZ_LOGIN_TIMEOUT: Duration = Duration::from_secs(20 * 60);
/// How long az may take to print its code.
const CODE_TIMEOUT: Duration = Duration::from_secs(60);
/// The login output kept for an error.
const MAX_CAPTURED_OUTPUT_CHARS: usize = 8_000;

/// An Azure AI Foundry or Azure OpenAI resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundryResource {
    pub id: String,
    pub account_name: String,
    /// `AIServices` or `OpenAI`.
    pub kind: String,
    pub location: Option<String>,
    pub resource_group: String,
    pub endpoint: String,
}

/// A model deployment on a resource.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AzDeployment {
    pub name: String,
    #[serde(default)]
    pub model_name: Option<String>,
    #[serde(default)]
    pub model_version: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AzCognitiveAccount {
    id: String,
    name: String,
    kind: String,
    #[serde(default)]
    location: Option<String>,
    #[serde(default)]
    resource_group: Option<String>,
    #[serde(default)]
    endpoint: Option<String>,
    #[serde(default)]
    custom_subdomain: Option<String>,
}

/// The resource endpoint of an account: an Azure OpenAI account's endpoint, an AI Services
/// account's Foundry host under its subdomain.
fn account_endpoint(account: &AzCognitiveAccount) -> Option<String> {
    match account.kind.as_str() {
        "OpenAI" => account
            .endpoint
            .as_deref()
            .map(str::trim)
            .filter(|endpoint| {
                url::Url::parse(endpoint).is_ok_and(|url| matches!(url.scheme(), "https" | "http"))
            })
            .map(|endpoint| endpoint.trim_end_matches('/').to_string()),
        "AIServices" => account
            .custom_subdomain
            .as_deref()
            .map(str::trim)
            .filter(|subdomain| !subdomain.is_empty())
            .map(|subdomain| format!("https://{subdomain}.services.ai.azure.com")),
        _ => None,
    }
}

/// The subscription's Foundry and Azure OpenAI resources.
pub async fn list_foundry_resources(subscription_id: Option<&str>) -> Vec<FoundryResource> {
    let mut args = vec![
        "cognitiveservices".to_string(),
        "account".to_string(),
        "list".to_string(),
    ];
    if let Some(subscription) = subscription_id {
        args.extend(["--subscription".to_string(), subscription.to_string()]);
    }
    args.extend([
        "--query".to_string(),
        "[].{id:id,name:name,kind:kind,location:location,resourceGroup:resourceGroup,endpoint:properties.endpoint,customSubdomain:properties.customSubDomainName}".to_string(),
        "--output".to_string(),
        "json".to_string(),
    ]);
    let Ok(raw) = run_az(&args).await else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<AzCognitiveAccount>>(&raw)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|account| {
            let resource_group = account.resource_group.clone()?;
            let endpoint = account_endpoint(&account)?;
            Some(FoundryResource {
                id: account.id,
                account_name: account.name,
                kind: account.kind,
                location: account.location,
                resource_group,
                endpoint,
            })
        })
        .collect()
}

/// The resource's deployments that finished provisioning.
pub async fn list_resource_deployments(
    resource: &FoundryResource,
    subscription_id: Option<&str>,
) -> Vec<AzDeployment> {
    let mut args = ["cognitiveservices", "account", "deployment", "list"]
        .map(String::from)
        .to_vec();
    if let Some(subscription) = subscription_id {
        args.extend(["--subscription".to_string(), subscription.to_string()]);
    }
    args.extend([
        "-g".to_string(),
        resource.resource_group.clone(),
        "-n".to_string(),
        resource.account_name.clone(),
        "--query".to_string(),
        "[].{name:name,modelName:properties.model.name,modelVersion:properties.model.version,state:properties.provisioningState}".to_string(),
        "--output".to_string(),
        "json".to_string(),
    ]);
    let Ok(raw) = run_az(&args).await else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<AzDeployment>>(&raw)
        .unwrap_or_default()
        .into_iter()
        .filter(|deployment| deployment.state.as_deref() == Some("Succeeded"))
        .collect()
}

/// `az login --use-device-code` in progress: the code it printed, and the run to wait for.
pub struct AzDeviceLogin {
    pub verification_url: String,
    pub user_code: String,
    child: Child,
    output: mpsc::UnboundedReceiver<String>,
    captured: String,
}

/// The page and code a device-code login prints (MSAL's "To sign in, use a web browser to
/// open the page <url> and enter the code <code> to authenticate.").
pub fn parse_device_code(line: &str) -> Option<(String, String)> {
    let url = line
        .split_whitespace()
        .find(|word| word.starts_with("https://"))?
        .trim_end_matches(['.', ',']);
    let mut words = line.split_whitespace();
    words.find(|word| *word == "code")?;
    let code = words.next()?.trim_end_matches(['.', ',']);
    (!code.is_empty()).then(|| (url.to_string(), code.to_string()))
}

fn forward_lines<R: AsyncRead + Unpin + Send + 'static>(
    reader: R,
    sender: mpsc::UnboundedSender<String>,
) {
    tokio::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if sender.send(line).is_err() {
                break;
            }
        }
    });
}

fn capture(captured: &mut String, line: &str) {
    captured.push_str(line);
    captured.push('\n');
    let excess = captured
        .chars()
        .count()
        .saturating_sub(MAX_CAPTURED_OUTPUT_CHARS);
    if excess > 0 {
        *captured = captured.chars().skip(excess).collect();
    }
}

/// Starts `az login --use-device-code`, for `tenant` when one is named (then allowing an account
/// without subscriptions), and waits for its code.
pub async fn start_device_login(tenant: Option<&str>) -> io::Result<AzDeviceLogin> {
    let mut command = Command::new(az_program());
    command.args(["login", "--use-device-code"]);
    if let Some(tenant) = tenant {
        command.args(["--tenant", tenant, "--allow-no-subscriptions"]);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            io::Error::other("Azure CLI (az) is not installed. Install it from https://learn.microsoft.com/cli/azure/install-azure-cli")
        } else {
            error
        }
    })?;
    let (sender, mut output) = mpsc::unbounded_channel();
    if let Some(stdout) = child.stdout.take() {
        forward_lines(stdout, sender.clone());
    }
    if let Some(stderr) = child.stderr.take() {
        forward_lines(stderr, sender);
    }
    let mut captured = String::new();
    let code = tokio::time::timeout(CODE_TIMEOUT, async {
        while let Some(line) = output.recv().await {
            capture(&mut captured, &line);
            if let Some(code) = parse_device_code(&line) {
                return Some(code);
            }
        }
        None
    })
    .await;
    match code {
        Ok(Some((verification_url, user_code))) => Ok(AzDeviceLogin {
            verification_url,
            user_code,
            child,
            output,
            captured,
        }),
        Ok(None) => {
            let status = child.wait().await?;
            Err(io::Error::other(login_error(status.code(), &captured)))
        }
        Err(_) => Err(io::Error::other("az login printed no device code")),
    }
}

fn login_error(code: Option<i32>, captured: &str) -> String {
    let details = captured.trim();
    let code = code.map_or_else(|| "a signal".to_string(), |code| code.to_string());
    if details.is_empty() {
        format!("az login exited with code {code}")
    } else {
        format!("az login exited with code {code}: {details}")
    }
}

impl AzDeviceLogin {
    /// Waits until the user finishes signing in, or the code expires.
    pub async fn wait(mut self) -> io::Result<()> {
        let captured = &mut self.captured;
        let output = &mut self.output;
        let drain = async {
            while let Some(line) = output.recv().await {
                capture(captured, &line);
            }
        };
        let (status, ()) = match tokio::time::timeout(AZ_LOGIN_TIMEOUT, async {
            tokio::join!(self.child.wait(), drain)
        })
        .await
        {
            Ok(result) => result,
            Err(_) => return Err(io::Error::other("az login timed out after 20 minutes")),
        };
        let status = status?;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(login_error(status.code(), &self.captured)))
        }
    }
}

/// The tenants an az error names, for a tenant-scoped retry.
pub fn tenant_suggestions(message: &str) -> Vec<String> {
    let mut found = Vec::new();
    for word in message.split(|ch: char| !(ch.is_ascii_hexdigit() || ch == '-')) {
        let is_uuid = word.len() == 36
            && word.chars().enumerate().all(|(index, ch)| {
                if matches!(index, 8 | 13 | 18 | 23) {
                    ch == '-'
                } else {
                    ch.is_ascii_hexdigit()
                }
            });
        if is_uuid && !found.iter().any(|seen: &String| seen == word) {
            found.push(word.to_string());
        }
    }
    found
}

/// Whether a login failure calls for a tenant-scoped retry.
pub fn is_tenant_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("aadsts")
        || lower.contains("no subscriptions found")
        || lower.contains("please provide a valid tenant")
        || (lower.contains("tenant") && lower.contains("not found"))
}

#[cfg(all(test, unix))]
#[path = "azure_discovery_tests.rs"]
mod tests;
