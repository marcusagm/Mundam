//! Framework-independent wire types for the first declarative inspector contribution.

use serde::{Deserialize, Serialize};

/// Declarative metadata and contributions supplied by a plugin author.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    pub manifest_version: u32,
    pub id: String,
    pub name: String,
    pub description: String,
    pub keywords: Vec<String>,
    pub icon: String,
    pub targets: Vec<Target>,
    pub version: String,
    pub publisher: String,
    pub license: String,
    pub engines: Engines,
    pub permissions: Vec<Permission>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub optional_permissions: Vec<Permission>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<PluginWorker>,
    pub contributes: Contributions,
}

/// The worker associated with the executable slot of a signed package.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PluginWorker {
    pub id: String,
    pub abi: WorkerAbi,
}

/// Explicit ABI identifiers prevent a probe module from being treated as a WIT component.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkerAbi {
    PreviewProbeV1,
    WitPreviewCheckV1,
    WitImageHistogramV1,
}

impl WorkerAbi {
    /// Identifies brokered WIT workers eligible for durable thumbnail jobs.
    pub fn is_wit_preview(self) -> bool {
        matches!(self, Self::WitPreviewCheckV1 | Self::WitImageHistogramV1)
    }
}

/// A pair of constraints that must both match the same executor.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub platform: Platform,
    pub architecture: Architecture,
}

/// The portable manifest vocabulary for operating systems.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    All,
    Windows,
    Mac,
    Linux,
}

/// The executor architecture vocabulary. Arm refers to 32-bit ARM.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Architecture {
    All,
    X64,
    Arm64,
    Arm,
}

/// Required stable host API interval, independent of the desktop version.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Engines {
    pub mundam_api: String,
}

/// Capability names recognized by this SDK. Declaring one does not grant it.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub enum Permission {
    #[serde(rename = "selection.read")]
    SelectionRead,
    #[serde(rename = "assetPreview.read")]
    AssetPreviewRead,
    #[serde(rename = "worker.thumbnailPublished")]
    ThumbnailPublishedWorker,
    #[serde(rename = "assetData.own.read")]
    OwnDataRead,
    #[serde(rename = "assetData.own.write")]
    OwnDataWrite,
}

/// Initial extension points available as data to any host renderer.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Contributions {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asset_fields: Vec<AssetField>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inspector_sections: Vec<InspectorSection>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub screens: Vec<PluginScreen>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<PluginCommand>,
}

/// A named host action and an optional shortcut recommendation.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PluginCommand {
    pub id: String,
    pub title: String,
    pub action: CommandAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_shortcut: Option<String>,
}

/// Action vocabulary interpreted by the host.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum CommandAction {
    OpenScreen { screen: String },
}

/// A built-in view layout filled with declarative text.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PluginScreen {
    pub id: String,
    pub title: String,
    pub blocks: Vec<ScreenBlock>,
}

/// Presentation blocks supported by a v1 screen.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum ScreenBlock {
    Paragraph { text: String },
    List { items: Vec<String> },
}

/// A versioned value in the plugin's own asset namespace.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AssetField {
    pub id: String,
    #[serde(rename = "type")]
    pub field_type: FieldType,
    pub schema_version: u32,
    pub default: bool,
}

/// Value type supported by the first declarative editor.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldType {
    Boolean,
}

/// Inspector composition for one selection context.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InspectorSection {
    pub id: String,
    pub title: String,
    /// Adds a gallery toolbar action that reveals this section for the current selection.
    #[serde(
        rename = "viewportActionLabel",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub viewport_action_label: Option<String>,
    /// Adds a link to this section under the plugin's name in the gallery sidebar.
    #[serde(
        rename = "sidebarLinkLabel",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub sidebar_link_label: Option<String>,
    /// Adds an action to reveal this section from the gallery title bar.
    #[serde(
        rename = "titleBarActionLabel",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub title_bar_action_label: Option<String>,
    pub when: SelectionCondition,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<InspectorField>,
    /// Displays the signed worker's versioned result in a host-rendered control.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<InspectorResult>,
}

/// Read-only result types supported by the Inspector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum InspectorResult {
    ImageHistogram,
}

/// An explicit selection predicate without user-supplied expressions.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SelectionCondition {
    pub selection_count: u32,
}

/// An editor bound to a field declared by the same manifest.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InspectorField {
    pub field: String,
    pub label: String,
    pub control: Control,
    #[serde(default)]
    pub read_only: bool,
}

/// Host-rendered editor control supplied by the v1 inspector.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Control {
    Checkbox,
}
