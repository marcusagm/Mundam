//! SQLite implementation of the `TransactionalAssetLedger` port.
//!
//! Acts as the transactional router and domain-event emitter for all write
//! operations. It begins a SQLite transaction, delegates execution to the
//! appropriate specialized handler in `handlers/`, commits the transaction,
//! runs any post-commit Saga (Outbox) steps, and finally publishes domain
//! events on the `AppEventBus`.
//!
//! **Architectural Invariant**: This module must contain ZERO lines of raw SQL
//! or business logic. All mutations are delegated to `handlers/*_handler.rs`
//! and all shared infrastructure utilities live in `handlers/shared.rs`.
use async_trait::async_trait;
use sqlx::SqlitePool;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::core::error::{AppError, AppResult};
use crate::core::events::{AppEventBus, DomainEvent};
use crate::core::ledger::command::LedgerCommand;
use crate::core::ledger::port::TransactionalAssetLedger;
use crate::core::models::asset::Asset;
use crate::core::plugins::asset_data::{
    PluginAssetDataLedger, PluginAssetFieldKey, PluginBooleanField, PluginBooleanWrite,
    PluginBooleanWriteOutcome,
};
use crate::core::plugins::data_management::{
    StoredPluginData, StoredPluginDataReview, StoredPluginOwner,
};
use crate::core::plugins::derived_data::{
    PluginDerivedDataLedger, PluginDerivedResultKey, PluginPreviewArtifact, PluginPreviewRevision,
    PluginPreviewSource,
};
use serde_json::{Map, Value};

#[cfg(test)]
#[path = "ledger_concurrency_tests.rs"]
mod concurrency_tests;

/// SQLite implementation of the Asset Ledger.
///
/// This adapter acts as a **pure transactional router**: it opens a transaction,
/// dispatches the command to the appropriate handler module, commits, executes
/// any Saga post-commit steps, and publishes domain events. It intentionally
/// contains no SQL queries or business rules itself.
pub struct SqliteAssetLedger {
    pool: SqlitePool,
    settings_repository: Option<Arc<dyn crate::core::settings::SettingsRepository>>,
    event_bus: Arc<dyn AppEventBus>,
    /// Root directory for app-local data. Used by post-commit Saga steps
    /// to resolve trash file paths without leaking infrastructure concerns
    /// into domain payloads.
    app_data_directory: PathBuf,
    /// Paths touched by Saga file moves, shared with the watcher-driven indexer
    /// so it ignores events caused by the Ledger itself.
    path_guard: Arc<crate::core::path_guard::LedgerPathGuard>,
}

impl SqliteAssetLedger {
    /// Creates a new instance of the SqliteAssetLedger.
    ///
    /// # Arguments
    ///
    /// * `pool` - The database connection pool.
    /// * `event_bus` - The event bus for publishing domain events.
    /// * `app_data_directory` - The root directory for app-local data,
    ///   used to resolve trash paths in Saga post-commit steps.
    /// * `path_guard` - Registry of paths the watcher must ignore.
    pub fn new(
        pool: SqlitePool,
        event_bus: Arc<dyn AppEventBus>,
        app_data_directory: PathBuf,
        path_guard: Arc<crate::core::path_guard::LedgerPathGuard>,
    ) -> Self {
        Self {
            pool,
            settings_repository: None,
            event_bus,
            app_data_directory,
            path_guard,
        }
    }
    /// Connects trusted runtime preferences while preserving standalone adapter defaults.
    pub fn with_settings_repository(
        mut self,
        repository: Arc<dyn crate::core::settings::SettingsRepository>,
    ) -> Self {
        self.settings_repository = Some(repository);
        self
    }

    async fn library_record(
        &self,
        operation: crate::core::ledger::library_operation::LibraryOperation,
    ) -> AppResult<(Asset, crate::core::library::LibraryOperationResult)> {
        let budget = if matches!(
            operation,
            crate::core::ledger::library_operation::LibraryOperation::DeleteFolder { .. }
        ) {
            match &self.settings_repository {
                Some(repository) => crate::core::library::policy::recovery_budget(
                    repository
                        .load()
                        .await?
                        .extra
                        .get("folder_recovery_max_bytes"),
                )?,
                None => crate::core::library::policy::DEFAULT_RECOVERY_BUDGET,
            }
        } else {
            crate::core::library::policy::DEFAULT_RECOVERY_BUDGET
        };
        super::library_operations::execute_record(
            &self.pool,
            self.event_bus.as_ref(),
            &self.path_guard,
            &self.app_data_directory,
            operation,
            budget,
        )
        .await
    }
}

#[async_trait]
impl PluginAssetDataLedger for SqliteAssetLedger {
    async fn list_stored_plugin_data(&self) -> AppResult<Vec<StoredPluginData>> {
        let mut connection = self.pool.acquire().await?;
        super::plugin_data_management::inventory(&mut connection).await
    }

    async fn review_stored_plugin_data(
        &self,
        owner: &StoredPluginOwner,
    ) -> AppResult<StoredPluginDataReview> {
        let mut transaction = self.pool.begin().await?;
        let review = super::plugin_data_management::review(&mut transaction, owner).await?;
        transaction.commit().await?;
        Ok(review)
    }

    async fn purge_stored_plugin_data(
        &self,
        owner: &StoredPluginOwner,
        revision: &str,
    ) -> AppResult<bool> {
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let purged =
            super::plugin_data_management::purge(&mut transaction, owner, revision).await?;
        transaction.commit().await?;
        Ok(purged)
    }

    async fn read_plugin_boolean(
        &self,
        key: &PluginAssetFieldKey,
    ) -> AppResult<Option<PluginBooleanField>> {
        let mut connection = self.pool.acquire().await?;
        super::plugin_asset_data::read_boolean(&mut connection, key).await
    }

    async fn write_plugin_boolean(
        &self,
        key: &PluginAssetFieldKey,
        write: PluginBooleanWrite,
    ) -> AppResult<PluginBooleanWriteOutcome> {
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let outcome = super::plugin_asset_data::write_boolean(&mut transaction, key, write).await?;
        transaction.commit().await?;
        Ok(outcome)
    }
}

#[async_trait]
impl PluginDerivedDataLedger for SqliteAssetLedger {
    async fn plugin_catalog_id(&self) -> AppResult<String> {
        let mut connection = self.pool.acquire().await?;
        super::plugin_data_management::catalog_id(&mut connection).await
    }

    async fn plugin_preview_source(
        &self,
        asset_id: &str,
    ) -> AppResult<Option<PluginPreviewSource>> {
        let mut connection = self.pool.acquire().await?;
        super::plugin_derived_data::preview_source(&mut connection, asset_id).await
    }

    async fn plugin_preview_artifact(
        &self,
        asset_id: &str,
    ) -> AppResult<Option<PluginPreviewArtifact>> {
        let mut connection = self.pool.acquire().await?;
        super::plugin_derived_data::preview_artifact(&mut connection, asset_id).await
    }

    async fn read_plugin_derived_result(
        &self,
        key: &PluginDerivedResultKey,
        source: PluginPreviewRevision,
    ) -> AppResult<Option<Map<String, Value>>> {
        let mut transaction = self.pool.begin().await?;
        let value = super::plugin_derived_data::read_result(&mut transaction, key, source).await?;
        transaction.commit().await?;
        Ok(value)
    }

    async fn write_plugin_derived_result(
        &self,
        key: &PluginDerivedResultKey,
        source: PluginPreviewRevision,
        value: Map<String, Value>,
    ) -> AppResult<bool> {
        let encoded = super::plugin_derived_data::encode_result(key, &value)?;
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let stored =
            super::plugin_derived_data::write_result(&mut transaction, key, source, encoded)
                .await?;
        transaction.commit().await?;
        Ok(stored)
    }
}

/// Implementation of the TransactionalAssetLedger trait for SqliteAssetLedger.
///
/// This trait is used to execute commands that modify the state of the asset ledger.
///
/// # Arguments
///
/// * `command` - The command to execute.
///
/// # Returns
///
/// A `Result` containing the updated asset or an error.
#[async_trait]
impl TransactionalAssetLedger for SqliteAssetLedger {
    async fn review_folder_unlink(
        &self,
        folder_id: &str,
    ) -> AppResult<crate::core::library::FolderUnlinkImpact> {
        let mut transaction = self.pool.begin().await?;
        let impact =
            super::handlers::folder_removal::unlink_impact(&mut transaction, folder_id).await?;
        transaction.commit().await?;
        Ok(impact)
    }

    async fn import_preparation_destination(
        &self,
        authority: &crate::core::imports::publication::PublicationAuthority,
        folder_id: &str,
        has_tags: bool,
    ) -> AppResult<crate::core::imports::publication::ImportPreparationDestination> {
        super::library_operations::imports::preparation_destination(
            &self.pool, authority, folder_id, has_tags,
        )
        .await
    }

    async fn reconcile_import_attempt(
        &self,
        catalog_id: &str,
        attempt: &crate::core::imports::publication::ImportPublicationAttempt,
    ) -> AppResult<Option<crate::core::imports::publication::PublishedImport>> {
        super::library_operations::imports::reconcile_attempt(
            &self.pool,
            &self.app_data_directory,
            catalog_id,
            attempt,
        )
        .await
    }

    async fn publish_prepared_import(
        &self,
        command: crate::core::imports::publication::PublishPreparedImport,
    ) -> AppResult<crate::core::imports::publication::PublishedImport> {
        let pool = self.pool.clone();
        let events = self.event_bus.clone();
        let guard = self.path_guard.clone();
        let app_data = self.app_data_directory.clone();
        // An abandoned caller must leave the writer and journal under the same owner.
        tokio::spawn(async move {
            super::library_operations::imports::publish(
                &pool,
                events.as_ref(),
                &guard,
                &app_data,
                command,
            )
            .await
        })
        .await
        .map_err(|error| AppError::Internal(error.to_string()))?
    }

    async fn reconcile_processing_artifacts(
        &self,
        ticket: Option<&crate::core::processing::ProcessingTicket>,
    ) -> AppResult<()> {
        crate::infra::filesystem::asset_cache::prune_processing_artifacts(
            &self.pool,
            &self.app_data_directory,
            ticket,
        )
        .await
    }
    async fn commit_processing(
        &self,
        ticket: &crate::core::processing::ProcessingTicket,
        result: crate::core::processing::ProcessingResult,
    ) -> AppResult<bool> {
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let Some(events) = crate::infra::database::handlers::processing_handler::commit(
            &mut transaction,
            ticket,
            result,
        )
        .await?
        else {
            return Ok(false);
        };
        transaction.commit().await?;
        for event in events {
            if let Err(error) = self.event_bus.publish(event) {
                tracing::warn!(%error, "Processing result committed but its wake-up event was lost");
            }
        }
        Ok(true)
    }

    async fn execute_library(
        &self,
        operation: crate::core::ledger::library_operation::LibraryOperation,
    ) -> AppResult<crate::core::library::LibraryOperationResult> {
        Ok(self.library_record(operation).await?.1)
    }

    async fn observe_file_identities(&self, paths: Vec<PathBuf>) -> AppResult<()> {
        for batch in paths.chunks(256) {
            let mut identities = Vec::new();
            for path in batch {
                if let Ok(identity) = crate::infra::filesystem::identity::read(path).await {
                    identities.push((path.clone(), identity));
                }
            }
            self.remember_file_identities(identities).await?;
        }
        Ok(())
    }

    async fn remember_file_identities(
        &self,
        identities: Vec<(PathBuf, crate::core::library::FileIdentity)>,
    ) -> AppResult<()> {
        crate::infra::database::handlers::library::identities::remember(&self.pool, identities)
            .await
    }

    /// Executes a command that modifies the state of the asset ledger.
    async fn execute(&self, command: LedgerCommand) -> AppResult<Asset> {
        if let LedgerCommand::LibraryOperation(operation) = command {
            return Ok(self.library_record(operation).await?.0);
        }
        let _library_operation = super::library_operations::LIBRARY_GATE.lock().await;
        super::library_operations::journal::recover(&self.pool, &self.app_data_directory).await?;
        let mut tx = if matches!(
            &command,
            LedgerCommand::BatchCreate(_)
                | LedgerCommand::CreateFolder(_)
                | LedgerCommand::RemoveFolder(_)
        ) {
            self.pool.begin_with("BEGIN IMMEDIATE").await?
        } else {
            self.pool.begin().await?
        };

        // 1. Resolve and expand commands (Handle Batch expansion but NOT BatchCreate)
        let commands_to_process = match &command {
            LedgerCommand::Batch(cmds) => cmds.clone(),
            // DO NOT MAP BatchCreate into CreateAsset!
            // It must be passed to execute_single as a single BatchCreate
            // so we don't trigger per-file lock-heavy checks.
            _ => vec![command.clone()],
        };

        // 2. Execute commands and collect results
        let mut results = Vec::new();
        let mut removed_folder_assets = Vec::new();
        let mut removed_folder_ids = Vec::new();
        for command_item in commands_to_process {
            if let LedgerCommand::RemoveFolder(payload) = &command_item {
                removed_folder_ids.push(payload.folder_id.clone());
                removed_folder_assets.extend(
                    crate::infra::database::handlers::folder_removal::collect_assets(
                        &mut tx,
                        &payload.folder_id,
                    )
                    .await?,
                );
            }
            let asset = self.execute_single(&mut tx, command_item.clone()).await?;
            results.push((asset, command_item));
        }

        tx.commit().await?;

        let removed_asset_ids = removed_folder_assets
            .iter()
            .map(|asset| asset.id.clone())
            .collect();
        let cache_cleanup_result = crate::infra::filesystem::asset_cache::remove_asset_artifacts(
            &self.app_data_directory,
            &removed_asset_ids,
        )
        .await;

        // 2.5 Post-commit Saga Execution (Filesystem Operations)
        for (asset, command_item) in &results {
            match command_item {
                LedgerCommand::DeleteAsset {
                    physical_delete: true,
                    path: Some(path_reference),
                    ..
                } => {
                    self.execute_saga_physical_delete(asset, path_reference)
                        .await;
                }
                LedgerCommand::MoveToTrash(_) => {
                    self.execute_saga_move_to_trash(asset).await;
                }
                LedgerCommand::RestoreFromTrash(_) => {
                    self.execute_saga_restore_from_trash(asset).await;
                }
                _ => {}
            }
        }

        // 3. Publish Domain Events only AFTER commit
        // Individual BatchCreate events would overflow the broadcast channel.
        match &command {
            LedgerCommand::BatchCreate(_) => {}
            _ => {
                for (asset, command_item) in &results {
                    self.emit_event_for_command(asset, command_item)?;
                }
            }
        }

        if !removed_folder_ids.is_empty() {
            self.event_bus.publish(DomainEvent::LibraryFoldersRemoved {
                folder_ids: removed_folder_ids,
                removed_asset_count: removed_folder_assets.len(),
            })?;
        }

        // Return the last asset in the batch (or the only asset if not a batch)
        let last_asset = results.into_iter().last().map(|(a, _)| a).ok_or_else(|| {
            AppError::Internal("Transaction succeeded but no results were returned".to_string())
        })?;

        cache_cleanup_result?;
        Ok(last_asset)
    }
}

impl SqliteAssetLedger {
    /// Internal helper to emit domain events after a successful commit.
    fn emit_event_for_command(&self, asset: &Asset, command: &LedgerCommand) -> AppResult<()> {
        match command {
            LedgerCommand::CreateAsset(_) | LedgerCommand::BatchCreate(_) => {
                self.event_bus.publish(DomainEvent::AssetCreated {
                    asset_id: asset.id.clone(),
                    path: asset.path.to_string_lossy().to_string(),
                    format: asset.format_type.clone(),
                })?;
            }
            LedgerCommand::UpdateTags(p) => {
                self.event_bus.publish(DomainEvent::AssetTagsUpdated {
                    asset_id: asset.id.clone(),
                    active_tags: p.tags_to_add.clone(),
                })?;
            }
            LedgerCommand::UpdateAsset(_) => {
                self.event_bus.publish(DomainEvent::AssetMetadataUpdated {
                    asset_id: asset.id.clone(),
                })?;
            }
            LedgerCommand::DeleteAsset { .. } => {
                self.event_bus.publish(DomainEvent::AssetDeleted {
                    asset_id: asset.id.clone(),
                    folder_id: asset.folder_id.clone(),
                })?;
            }
            LedgerCommand::CreateFolder(_) => {
                self.event_bus.publish(DomainEvent::FolderCreated {
                    folder_id: asset.id.clone(),
                    parent_id: asset.folder_id.clone(),
                    name: asset.name.clone(),
                    path: asset.path.to_string_lossy().to_string(),
                })?;
            }
            LedgerCommand::SetAssetFolder { .. } => {
                self.event_bus.publish(DomainEvent::AssetFolderChanged {
                    asset_id: asset.id.clone(),
                    folder_id: asset.folder_id.clone(),
                })?;
            }
            LedgerCommand::RenameFolder(payload) => {
                self.event_bus.publish(DomainEvent::FolderMetadataUpdated {
                    folder_id: payload.folder_id.clone(),
                })?;
            }
            LedgerCommand::UpdateThumbnail { thumbnail_path, .. } => {
                self.event_bus.publish(DomainEvent::ThumbnailGenerated {
                    asset_id: asset.id.clone(),
                    path: thumbnail_path.clone(),
                    format: asset.format_type.clone(),
                    published_at_ms: None,
                })?;
            }
            LedgerCommand::UpdateAssetColors(_) => {
                self.event_bus.publish(DomainEvent::ExtractionCompleted {
                    asset_id: asset.id.clone(),
                    capability: "COLORS".to_string(),
                })?;
            }
            LedgerCommand::CreateTag(_) => {
                self.event_bus.publish(DomainEvent::TagCreated {
                    id: asset.id.clone(),
                    name: asset.name.clone(),
                })?;
            }
            LedgerCommand::ImportTags(_) => {
                self.event_bus.publish(DomainEvent::TagUpdated {
                    id: asset.id.clone(),
                })?;
            }
            LedgerCommand::UpdateTag(tag_payload) => {
                self.event_bus.publish(DomainEvent::TagUpdated {
                    id: tag_payload.id.clone(),
                })?;
            }
            LedgerCommand::DeleteTag { id } => {
                self.event_bus
                    .publish(DomainEvent::TagDeleted { id: id.clone() })?;
            }
            LedgerCommand::CreateSmartFolder(_) => {
                self.event_bus.publish(DomainEvent::SmartFolderCreated {
                    id: asset.id.clone(),
                    name: asset.name.clone(),
                })?;
            }
            LedgerCommand::UpdateSmartFolder(sf_payload) => {
                self.event_bus.publish(DomainEvent::SmartFolderUpdated {
                    id: sf_payload.id.clone(),
                })?;
            }
            LedgerCommand::DeleteSmartFolder(sf_payload) => {
                self.event_bus.publish(DomainEvent::SmartFolderDeleted {
                    id: sf_payload.id.clone(),
                })?;
            }
            LedgerCommand::UpdateAssetRating(p) => {
                self.event_bus.publish(DomainEvent::AssetMetadataUpdated {
                    asset_id: p.asset_id.clone(),
                })?;
            }
            LedgerCommand::UpdateAssetDiscovery(p) => {
                self.event_bus.publish(DomainEvent::AssetMetadataUpdated {
                    asset_id: p.asset_id.clone(),
                })?;
            }
            LedgerCommand::UpdateAssetNotes(p) => {
                self.event_bus.publish(DomainEvent::AssetMetadataUpdated {
                    asset_id: p.asset_id.clone(),
                })?;
            }
            LedgerCommand::ToggleFavorite(p) => {
                self.event_bus.publish(DomainEvent::AssetMetadataUpdated {
                    asset_id: p.asset_id.clone(),
                })?;
            }
            LedgerCommand::MoveToTrash(p) => {
                self.event_bus.publish(DomainEvent::AssetMetadataUpdated {
                    asset_id: p.asset_id.clone(),
                })?;
            }
            LedgerCommand::RestoreFromTrash(p) => {
                self.event_bus.publish(DomainEvent::AssetMetadataUpdated {
                    asset_id: p.asset_id.clone(),
                })?;
            }
            LedgerCommand::UpdateFormat { asset_id, .. } => {
                self.event_bus.publish(DomainEvent::AssetMetadataUpdated {
                    asset_id: asset_id.clone(),
                })?;
            }
            LedgerCommand::UpdateTechnicalMetadata(p) => {
                self.event_bus.publish(DomainEvent::AssetMetadataUpdated {
                    asset_id: p.asset_id.clone(),
                })?;
            }
            LedgerCommand::ReextractColors { asset_id } => {
                self.event_bus.publish(DomainEvent::ReextractAssetColors {
                    asset_id: asset_id.clone(),
                })?;
            }
            LedgerCommand::RegenerateThumbnail { asset_id } => {
                self.event_bus.publish(DomainEvent::ThumbnailInvalidated {
                    asset_id: asset_id.clone(),
                })?;
            }
            LedgerCommand::AddTagsToAssetsBatch(p)
            | LedgerCommand::RemoveTagsFromAssetsBatch(p)
            | LedgerCommand::ReplaceTagsForAssetsBatch(p) => {
                for asset_id in &p.asset_ids {
                    self.event_bus.publish(DomainEvent::AssetTagsUpdated {
                        asset_id: asset_id.clone(),
                        active_tags: p.tag_ids.clone(),
                    })?;
                }
            }
            _ => {
                // Other commands without specific domain events
            }
        }
        Ok(())
    }

    /// Pure dispatch table: routes each `LedgerCommand` variant to the
    /// appropriate handler module. Contains no SQL or business logic.
    async fn execute_single(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        command: LedgerCommand,
    ) -> AppResult<Asset> {
        use crate::infra::database::handlers::{
            asset_handler, folder_handler, metadata_handler, smart_folder_handler, tags_handler,
            thumbnail_handler,
        };

        match command {
            LedgerCommand::LibraryOperation(_) => Err(AppError::ValidationFailed(
                "Managed operations cannot be nested in batches".into(),
            )),
            LedgerCommand::CreateAsset(payload) => asset_handler::handle_create(tx, payload).await,
            LedgerCommand::BatchCreate(payloads) => {
                asset_handler::handle_batch_create(tx, payloads).await
            }
            LedgerCommand::UpdateAsset(payload) => {
                asset_handler::handle_update_asset(tx, payload).await
            }
            LedgerCommand::MarkAsStale { asset_id } => {
                asset_handler::handle_mark_as_stale(tx, &asset_id).await
            }
            LedgerCommand::DeleteAsset {
                asset_id,
                path,
                physical_delete,
            } => asset_handler::handle_delete_asset(tx, asset_id, path, physical_delete).await,
            LedgerCommand::SetAssetFolder {
                asset_id,
                folder_id,
            } => asset_handler::handle_set_asset_folder(tx, &asset_id, folder_id.as_deref()).await,
            LedgerCommand::UpdateTags(payload) => {
                tags_handler::handle_update_tags(tx, payload).await
            }
            LedgerCommand::ImportTags(payload) => {
                crate::infra::database::handlers::tag_import::handle_import(tx, payload).await
            }
            LedgerCommand::CreateTag(payload) => tags_handler::handle_create_tag(tx, payload).await,
            LedgerCommand::UpdateTag(payload) => tags_handler::handle_update_tag(tx, payload).await,
            LedgerCommand::DeleteTag { id } => tags_handler::handle_delete_tag(tx, id).await,
            LedgerCommand::AddTagsToAssetsBatch(payload) => {
                tags_handler::handle_add_tags_to_assets_batch(tx, payload).await
            }
            LedgerCommand::RemoveTagsFromAssetsBatch(payload) => {
                tags_handler::handle_remove_tags_from_assets_batch(tx, payload).await
            }
            LedgerCommand::ReplaceTagsForAssetsBatch(payload) => {
                tags_handler::handle_replace_tags_for_assets_batch(tx, payload).await
            }
            LedgerCommand::CreateFolder(payload) => {
                folder_handler::handle_create_folder(tx, payload).await
            }
            LedgerCommand::RemoveFolder(payload) => {
                folder_handler::handle_remove_folder(tx, payload).await
            }
            LedgerCommand::RenameFolder(payload) => {
                folder_handler::handle_rename_folder(tx, payload).await
            }
            LedgerCommand::UpdateThumbnail {
                asset_id,
                thumbnail_path,
            } => thumbnail_handler::handle_update_thumbnail(tx, &asset_id, &thumbnail_path).await,
            LedgerCommand::RegenerateThumbnail { asset_id } => {
                thumbnail_handler::handle_regenerate_thumbnail(tx, &asset_id).await
            }
            LedgerCommand::UpdateAssetColors(payload) => {
                metadata_handler::handle_update_asset_colors(tx, payload).await
            }
            LedgerCommand::UpdateAssetRating(payload) => {
                metadata_handler::handle_update_rating(tx, payload).await
            }
            LedgerCommand::UpdateAssetDiscovery(payload) => {
                super::handlers::discovery_handler::handle_update_discovery(tx, payload).await
            }
            LedgerCommand::UpdateAssetNotes(payload) => {
                metadata_handler::handle_update_notes(tx, payload).await
            }
            LedgerCommand::ToggleFavorite(payload) => {
                metadata_handler::handle_toggle_favorite(tx, payload).await
            }
            LedgerCommand::MoveToTrash(payload) => {
                asset_handler::handle_move_to_trash(tx, payload).await
            }
            LedgerCommand::RestoreFromTrash(payload) => {
                asset_handler::handle_restore_from_trash(tx, payload).await
            }
            LedgerCommand::UpdateFormat { asset_id, format } => {
                metadata_handler::handle_update_format(tx, &asset_id, &format).await
            }
            LedgerCommand::UpdateTechnicalMetadata(payload) => {
                metadata_handler::handle_update_technical_metadata(tx, payload).await
            }
            LedgerCommand::ReextractColors { asset_id } => {
                metadata_handler::handle_reextract_colors(tx, &asset_id).await
            }
            LedgerCommand::CreateSmartFolder(payload) => {
                smart_folder_handler::handle_create_smart_folder(tx, payload).await
            }
            LedgerCommand::UpdateSmartFolder(payload) => {
                smart_folder_handler::handle_update_smart_folder(tx, payload).await
            }
            LedgerCommand::DeleteSmartFolder(payload) => {
                smart_folder_handler::handle_delete_smart_folder(tx, payload).await
            }
            LedgerCommand::Batch(_) => Err(AppError::Internal(
                "Nested Batch commands are not supported".to_string(),
            )),
        }
    }

    /// Saga post-commit step: physically deletes a file from the filesystem.
    ///
    /// Mirrors the same PENDING→COMPLETED/FAILED lifecycle used by all Saga
    /// operations. If the file is already missing, the operation is considered
    /// successful (idempotent delete).
    async fn execute_saga_physical_delete(&self, asset: &Asset, path_reference: &Path) {
        let filesystem_result = tokio::fs::remove_file(path_reference).await;
        match filesystem_result {
            Ok(_) => {
                tracing::info!(
                    "Ledger: Physical delete SUCCESS for {}",
                    path_reference.display()
                );
                let _ = crate::infra::database::handlers::shared::update_operation_status(
                    &self.pool,
                    &asset.id,
                    "DELETE_ASSET",
                    "COMPLETED",
                    None,
                )
                .await;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                tracing::info!(
                    "Ledger: Physical file already missing for {}",
                    path_reference.display()
                );
                let _ = crate::infra::database::handlers::shared::update_operation_status(
                    &self.pool,
                    &asset.id,
                    "DELETE_ASSET",
                    "COMPLETED",
                    None,
                )
                .await;
            }
            Err(error) => {
                tracing::warn!(
                    "Ledger: Physical delete FAILED for {}: {}",
                    path_reference.display(),
                    error
                );
                let error_message = error.to_string();
                let _ = crate::infra::database::handlers::shared::update_operation_status(
                    &self.pool,
                    &asset.id,
                    "DELETE_ASSET",
                    "FAILED",
                    Some(&error_message),
                )
                .await;
            }
        }
    }

    /// Saga post-commit step: physically moves a file into the trash directory.
    ///
    /// After the DB transaction has set `deleted_at`, this method moves the
    /// physical file into `{app_data}/trash/` using the centralized path logic
    /// from `core::trash`. This eliminates the previously duplicated FS move
    /// code from both `delivery/mutations.rs` and `delivery/duplicates.rs`.
    ///
    /// The trash directory is created on-demand if it does not exist.
    async fn execute_saga_move_to_trash(&self, asset: &Asset) {
        let Some(deleted_at) = asset.deleted_at else {
            tracing::warn!(
                "Ledger: MoveToTrash Saga skipped for {} — deleted_at is None after commit",
                asset.id
            );
            return;
        };

        let trash_directory = crate::core::trash::trash_directory(&self.app_data_directory);
        if !trash_directory.exists() {
            if let Err(directory_creation_error) = std::fs::create_dir_all(&trash_directory) {
                tracing::error!(
                    "Ledger: Failed to create trash directory {}: {}",
                    trash_directory.display(),
                    directory_creation_error
                );
                let error_message = directory_creation_error.to_string();
                let _ = crate::infra::database::handlers::shared::update_operation_status(
                    &self.pool,
                    &asset.id,
                    "MOVE_TO_TRASH",
                    "FAILED",
                    Some(&error_message),
                )
                .await;
                return;
            }
        }

        let Some(trash_path) = crate::core::trash::build_trash_path(
            &self.app_data_directory,
            &asset.id,
            &asset.path,
            &deleted_at,
        ) else {
            tracing::warn!(
                "Ledger: MoveToTrash Saga skipped for {} — could not build trash path from {:?}",
                asset.id,
                asset.path
            );
            return;
        };

        if !asset.path.exists() {
            tracing::info!(
                "Ledger: MoveToTrash — source file already missing for {}",
                asset.id
            );
            let _ = crate::infra::database::handlers::shared::update_operation_status(
                &self.pool,
                &asset.id,
                "MOVE_TO_TRASH",
                "COMPLETED",
                None,
            )
            .await;
            return;
        }

        self.path_guard.mark(&asset.path);
        self.path_guard.mark(&trash_path);
        let rename_result = tokio::fs::rename(&asset.path, &trash_path).await;
        self.path_guard.mark(&asset.path);

        match rename_result {
            Ok(_) => {
                tracing::info!(
                    "Ledger: MoveToTrash SUCCESS for {} → {}",
                    asset.id,
                    trash_path.display()
                );
                let _ = crate::infra::database::handlers::shared::update_operation_status(
                    &self.pool,
                    &asset.id,
                    "MOVE_TO_TRASH",
                    "COMPLETED",
                    None,
                )
                .await;
            }
            Err(error) => {
                tracing::warn!("Ledger: MoveToTrash FAILED for {}: {}", asset.id, error);
                let error_message = error.to_string();
                let _ = crate::infra::database::handlers::shared::update_operation_status(
                    &self.pool,
                    &asset.id,
                    "MOVE_TO_TRASH",
                    "FAILED",
                    Some(&error_message),
                )
                .await;
            }
        }
    }

    /// Saga post-commit step: physically restores a file from the trash directory
    /// back to its original path.
    ///
    /// After the DB transaction has cleared `deleted_at`, this method moves the
    /// file from `{app_data}/trash/` back to the original asset path. Uses the
    /// centralized `core::trash::resolve_physical_path` which handles both the
    /// timestamped format and the legacy naming convention.
    async fn execute_saga_restore_from_trash(&self, asset: &Asset) {
        let original_path = asset.path.clone();
        self.path_guard.mark(&original_path);
        // After RestoreFromTrash handler clears deleted_at, the asset no longer
        // has deleted_at set. We need to look up the most recent MOVE_TO_TRASH
        // audit log to find where the file was placed. However, the handler
        // already returned the asset with deleted_at = None. We use
        // resolve_physical_path with a re-constructed "trashed" state to find
        // the file in the trash directory.
        //
        // Since deleted_at has been cleared, we scan the trash directory for the
        // file matching this asset's ID pattern instead.
        let trash_directory = crate::core::trash::trash_directory(&self.app_data_directory);
        let asset_id_prefix = format!("{}_", asset.id);

        let trash_source_path = match std::fs::read_dir(&trash_directory) {
            Ok(entries) => {
                let mut found_path: Option<PathBuf> = None;
                for entry in entries.flatten() {
                    if entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with(&asset_id_prefix)
                    {
                        found_path = Some(entry.path());
                        break;
                    }
                }
                found_path
            }
            Err(_) => None,
        };

        let Some(source_path) = trash_source_path else {
            tracing::info!(
                "Ledger: RestoreFromTrash — file not found in trash for {} (may have been already restored)",
                asset.id
            );
            let _ = crate::infra::database::handlers::shared::update_operation_status(
                &self.pool,
                &asset.id,
                "RESTORE_FROM_TRASH",
                "COMPLETED",
                None,
            )
            .await;
            return;
        };

        if source_path == original_path {
            tracing::info!(
                "Ledger: RestoreFromTrash — source and target are the same for {}",
                asset.id
            );
            let _ = crate::infra::database::handlers::shared::update_operation_status(
                &self.pool,
                &asset.id,
                "RESTORE_FROM_TRASH",
                "COMPLETED",
                None,
            )
            .await;
            return;
        }

        let rename_result = tokio::fs::rename(&source_path, &original_path).await;
        self.path_guard.mark(&original_path);

        match rename_result {
            Ok(_) => {
                tracing::info!(
                    "Ledger: RestoreFromTrash SUCCESS for {} → {}",
                    asset.id,
                    original_path.display()
                );
                let _ = crate::infra::database::handlers::shared::update_operation_status(
                    &self.pool,
                    &asset.id,
                    "RESTORE_FROM_TRASH",
                    "COMPLETED",
                    None,
                )
                .await;
            }
            Err(error) => {
                tracing::warn!(
                    "Ledger: RestoreFromTrash FAILED for {}: {}",
                    asset.id,
                    error
                );
                let error_message = error.to_string();
                let _ = crate::infra::database::handlers::shared::update_operation_status(
                    &self.pool,
                    &asset.id,
                    "RESTORE_FROM_TRASH",
                    "FAILED",
                    Some(&error_message),
                )
                .await;
            }
        }
    }
}
