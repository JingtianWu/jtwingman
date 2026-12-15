use crate::JsonSchema;
use crate::TS;
use serde::Deserialize;
use serde::Serialize;

/// JT.app names itself, and the desktop driver it runs, once attached. The backend knows JT.app
/// and reaches the driver while this connection is open, and forgets both when it closes.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct DesktopDriverAttachParams {
    /// The absolute path of the Unix socket the driver's daemon listens on; none while JT.app
    /// runs no driver.
    #[ts(optional = nullable)]
    pub socket: Option<String>,
    /// The absolute path of the Unix socket JT.app's desktop helper (`jt-desktop`) listens on;
    /// none while JT.app runs no helper.
    #[ts(optional = nullable)]
    pub helper_socket: Option<String>,
    /// JT.app's bundle id, which no `computer_use` task ever acts on.
    pub bundle_id: String,
    /// JT.app's process, whose windows no task acts on and a look leaves out.
    pub pid: u32,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct DesktopDriverAttachResponse {}
