import { createResource, For, Show, type Component } from 'solid-js';
import type {
    PluginSettings,
    PluginSettingsClient,
    PluginWorkerIssue
} from '../../../../lib/plugins';
import { Button } from '../../../ui/Button';
import { SectionGroup } from '../../../ui/SectionGroup';

const issueLabels: Record<PluginWorkerIssue, string> = {
    timed_out: 'An attempt ran out of time.',
    resource_limit: 'The worker exceeded its processing limits.',
    invalid_worker: 'The worker is incompatible or returned an invalid result.',
    preview_rejected: 'The worker could not read the image preview.',
    guest_failure: 'The worker stopped unexpectedly.',
    host_failure: 'Mundam could not run or communicate with the worker.',
    lease_expired: 'An unfinished attempt lost its reservation.'
};

/** Presents a refreshable snapshot of worker activity without access to asset details. */
export const PluginWorkerActivitySection: Component<{
    settings: PluginSettings;
    load: PluginSettingsClient['workerActivity'];
}> = properties => {
    const [activity, { refetch }] = createResource(
        () => properties.settings,
        async () => properties.load().catch(() => null)
    );

    return (
        <SectionGroup
            title="Worker activity"
            description="Jobs for approved plugins in this catalog."
        >
            <div class="plugin-settings-section" aria-busy={activity.loading}>
                <div class="plugin-settings-actions">
                    <Button
                        size="sm"
                        variant="outline"
                        disabled={activity.loading}
                        onClick={() => void refetch()}
                    >
                        Refresh worker activity
                    </Button>
                </div>
                <Show when={activity.loading}>
                    <p role="status">Loading worker activity…</p>
                </Show>
                <Show when={!activity.loading && activity() === null}>
                    <p role="alert">Could not load worker activity. Refresh to try again.</p>
                </Show>
                <Show when={!activity.loading && activity()}>
                    {snapshot => (
                        <>
                            <Show when={snapshot().runtime === 'safe_mode'}>
                                <p>Worker execution is paused in safe mode.</p>
                            </Show>
                            <Show when={snapshot().runtime === 'unavailable'}>
                                <p>Worker execution is unavailable in this build.</p>
                            </Show>
                            <Show
                                when={snapshot().workers.length}
                                fallback={<p>No worker jobs for the current approvals.</p>}
                            >
                                <ul class="plugin-settings-list" aria-label="Plugin workers">
                                    <For each={snapshot().workers}>
                                        {worker => (
                                            <li class="plugin-settings-entry">
                                                <p>
                                                    <strong>
                                                        {properties.settings.installed.find(
                                                            plugin => plugin.id === worker.pluginId
                                                        )?.name ?? worker.pluginId}
                                                    </strong>
                                                    {' · '}
                                                    {worker.workerId}
                                                </p>
                                                <dl class="plugin-settings-details">
                                                    <dt>Queued</dt>
                                                    <dd>{worker.queued}</dd>
                                                    <dt>Running</dt>
                                                    <dd>{worker.running}</dd>
                                                    <dt>Waiting to retry</dt>
                                                    <dd>{worker.retrying}</dd>
                                                    <dt>Completed</dt>
                                                    <dd>{worker.completed}</dd>
                                                    <dt>Failed</dt>
                                                    <dd>{worker.failed}</dd>
                                                    <dt>Discarded</dt>
                                                    <dd>{worker.obsolete}</dd>
                                                </dl>
                                                <Show when={worker.lastIssue}>
                                                    {issue => <p>{issueLabels[issue()]}</p>}
                                                </Show>
                                            </li>
                                        )}
                                    </For>
                                </ul>
                            </Show>
                        </>
                    )}
                </Show>
            </div>
        </SectionGroup>
    );
};
