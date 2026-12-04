import { onMount, Show, type Component } from 'solid-js';
import type { InstalledPlugin, PluginSettings } from '../../../../lib/plugins';
import { Button } from '../../../ui/Button';
import { canEnableInstalledPlugin } from './installedPluginAvailability';

export interface PluginInstallNotice {
    plugin: InstalledPlugin;
    message: string;
    enabled?: boolean;
}

/** Confirms installation and offers explicit permission review for the displayed version. */
export const PluginInstallCompletion: Component<{
    notice: PluginInstallNotice;
    settings: PluginSettings;
    busy: boolean;
    onReview(pluginId: string): void;
}> = properties => {
    let message: HTMLParagraphElement | undefined;
    onMount(() => message?.focus());
    const canReview = () => {
        const { id, packageRevision } = properties.notice.plugin;
        const installed = properties.settings.installed.find(plugin => plugin.id === id);
        return (
            !properties.notice.enabled &&
            installed?.packageRevision === packageRevision &&
            canEnableInstalledPlugin(installed, properties.settings)
        );
    };

    return (
        <div class="plugin-settings-entry">
            <p ref={message} tabIndex={-1} role="status">
                {properties.notice.message}
            </p>
            <Show when={canReview()}>
                <div class="plugin-settings-actions">
                    <Button
                        size="sm"
                        disabled={properties.busy}
                        onClick={() => properties.onReview(properties.notice.plugin.id)}
                    >
                        Review permissions
                    </Button>
                </div>
            </Show>
        </div>
    );
};
