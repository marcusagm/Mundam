import type { InstalledPlugin, PluginSettings } from '../../../../lib/plugins';

/** Whether Settings can offer consent for this package in the current catalog. */
export function canEnableInstalledPlugin(
    plugin: InstalledPlugin,
    settings: PluginSettings
): boolean {
    return (
        !plugin.approved &&
        !settings.safeMode &&
        settings.publishers.some(
            publisher => publisher.namespace === plugin.publisher && !publisher.revoked
        )
    );
}
