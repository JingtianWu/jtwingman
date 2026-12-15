//! Keep JT's active data folder away from sandboxed commands.
//! The folder is write-denied where it would be writable, and its credentials are read-denied.
//! `read_file`, which reads in JT's own process, refuses the same credentials through
//! [`DataFolderProtection::denies_read`].

use super::FileSystemAccessMode;
use super::FileSystemSandboxEntry;
use super::FileSystemSandboxKind;
use super::FileSystemSandboxPolicy;
use super::FileSystemSandboxPolicyContext;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_path_uri::PathUri;

/// Model providers' credential profiles, and their selection state.
pub const CREDENTIALS_FOLDER_NAME: &str = "credentials";
/// Environment variables loaded at startup.
pub const ENV_FILE_NAME: &str = ".env";
/// MCP sign-ins when the keychain is unavailable or file storage is chosen.
pub const MCP_OAUTH_FILE_NAME: &str = ".credentials.json";
/// A sign-in from before credential profiles. Importing moves an API key out of it, but a file
/// holding a sign-in stays where it is.
const LEGACY_AUTH_FILE_NAME: &str = "auth.json";
/// Each coding agent's own home, holding its sign-in: Codex's `auth.json`, written from JT's key
/// or linked to the user's own, Gemini CLI's copied `oauth_creds.json`, and whatever else an
/// agent keeps there.
const EXECUTOR_HOMES_FOLDER_NAME: &str = "executor-homes";
/// Codex's sign-in in its home, which may link to the user's own Codex sign-in. It is named
/// apart from its folder so the file it links to is denied too.
const CODEX_EXECUTOR_AUTH: &str = "executor-homes/codex/auth.json";

/// Credentials JT keeps in its data folder; a folder is denied with everything in it.
const CREDENTIAL_FILE_NAMES: &[&str] = &[
    CREDENTIALS_FOLDER_NAME,
    ENV_FILE_NAME,
    MCP_OAUTH_FILE_NAME,
    LEGACY_AUTH_FILE_NAME,
    EXECUTOR_HOMES_FOLDER_NAME,
    CODEX_EXECUTOR_AUTH,
];

/// A data folder and its credential files, spelled by logical and real path so both
/// the policy checks and Seatbelt, which matches real paths, see them. Each file is
/// denied whether or not it exists, so a command running when one appears cannot read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataFolderProtection {
    folders: Vec<AbsolutePathBuf>,
    credentials: Vec<AbsolutePathBuf>,
}

impl DataFolderProtection {
    /// Whether `path` is one of the credentials, or inside one, as given or by its real path,
    /// so a link to a credential is denied too.
    pub fn denies_read(&self, path: &std::path::Path) -> bool {
        let real = path.canonicalize().ok();
        std::iter::once(path).chain(real.as_deref()).any(|path| {
            self.credentials
                .iter()
                .any(|credential| path.starts_with(credential.as_path()))
        })
    }

    /// Resolves the folder's real path and the target of each credential file that
    /// is a link.
    pub fn new(data_folder: &AbsolutePathBuf) -> Self {
        let mut folders = vec![data_folder.clone()];
        push_real_path(&mut folders, data_folder);
        let mut credentials = Vec::new();
        for folder in &folders {
            for name in CREDENTIAL_FILE_NAMES {
                let path = folder.join(name);
                if !credentials.contains(&path) {
                    credentials.push(path.clone());
                }
                push_real_path(&mut credentials, &path);
            }
        }
        Self {
            folders,
            credentials,
        }
    }
}

impl FileSystemSandboxPolicy {
    /// Makes the data folder read-only wherever it is writable, so read access never
    /// widens, and denies its credentials. Full access is left as it is.
    pub fn protect_data_folder(
        &mut self,
        protection: &DataFolderProtection,
        context: &FileSystemSandboxPolicyContext<'_>,
    ) {
        if self.kind != FileSystemSandboxKind::Restricted {
            return;
        }
        // Match through system aliases: the folder's real path must meet a writable root
        // spelled through `/var` or `/tmp`, as Seatbelt resolves both.
        let matching = self.prepare_local_matching(context).ok();
        let writable = protection
            .folders
            .iter()
            .filter(|folder| {
                let folder = PathUri::from_abs_path(folder);
                match &matching {
                    Some(matching) => matching.resolve_access(&folder),
                    None => self.resolve_access(&folder, context),
                }
                .can_write()
            })
            .cloned()
            .collect::<Vec<_>>();
        for folder in &writable {
            self.push_entry(folder, FileSystemAccessMode::Read);
        }
        for credential in &protection.credentials {
            self.push_entry(credential, FileSystemAccessMode::Deny);
        }
    }

    fn push_entry(&mut self, path: &AbsolutePathBuf, access: FileSystemAccessMode) {
        let entry = FileSystemSandboxEntry::new(path.clone().into(), access);
        if !self.entries.contains(&entry) {
            self.entries.push(entry);
        }
    }
}

fn push_real_path(paths: &mut Vec<AbsolutePathBuf>, path: &AbsolutePathBuf) {
    // Resolving a link reads only its target, never the file's contents.
    if let Ok(real) = path.as_path().canonicalize()
        && let Ok(real) = AbsolutePathBuf::from_absolute_path(real)
        && !paths.contains(&real)
    {
        paths.push(real);
    }
}

#[cfg(test)]
#[path = "data_folder_tests.rs"]
mod tests;
