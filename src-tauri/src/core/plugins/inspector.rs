//! Data-only contract between package permission policy and inspector renderers.

use serde::{Deserialize, Serialize};

/// A declarative section the host can render for a single selected asset.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginInspectorSection {
    pub plugin_id: String,
    pub plugin_name: String,
    pub section_id: String,
    pub package_revision: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub viewport_action_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sidebar_link_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_bar_action_label: Option<String>,
    pub fields: Vec<PluginInspectorField>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<mundam_plugin_sdk::InspectorResult>,
}

/// A field definition displays its declared default until the data broker supplies values.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginInspectorField {
    pub field_id: String,
    pub label: String,
    pub kind: InspectorFieldKind,
    pub default_value: bool,
}

/// Presentation controls accepted by the first inspector contract.
#[derive(Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum InspectorFieldKind {
    Checkbox,
}

/// The selected asset's read-only histogram and native job status.
#[derive(Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum PluginHistogramState {
    NeedsPreview,
    RuntimeUnavailable,
    ReadyToCalculate,
    Pending,
    Failed,
    Available { data: PluginHistogram },
}

/// Version-one cached RGB series. The application validates its counts before projection.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PluginHistogram {
    pub width: u32,
    pub height: u32,
    pub red: Vec<u32>,
    pub green: Vec<u32>,
    pub blue: Vec<u32>,
}

impl PluginHistogram {
    /// Validates the stored JSON shape independently of the worker's binary transport.
    pub fn is_valid(&self) -> bool {
        let pixel_count = u64::from(self.width) * u64::from(self.height);
        (1..=4096).contains(&self.width)
            && (1..=4096).contains(&self.height)
            && [&self.red, &self.green, &self.blue]
                .into_iter()
                .all(|channel| {
                    channel.len() == 256
                        && channel.iter().map(|&count| u64::from(count)).sum::<u64>() == pixel_count
                })
    }
}
