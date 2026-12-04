import { Show, type Component } from 'solid-js';
import type { PluginActivationReview, PluginPermission } from '../../../../lib/plugins';
import { PluginActivationConsent } from './PluginActivationConsent';

/** Presents feedback and consent at the action that requested activation. */
export const PluginActivationStep: Component<{
    review?: PluginActivationReview;
    failure: string;
    busy: boolean;
    onEnable(id: string, permissions: PluginPermission[]): void;
    onCancel(): void;
}> = properties => (
    <>
        <Show when={properties.failure}>
            <p role="alert">{properties.failure}</p>
        </Show>
        <Show when={properties.review} keyed>
            {review => (
                <PluginActivationConsent
                    review={review}
                    busy={properties.busy}
                    onEnable={(id, permissions) => properties.onEnable(id, permissions)}
                    onCancel={() => properties.onCancel()}
                />
            )}
        </Show>
    </>
);
