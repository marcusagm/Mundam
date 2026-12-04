import {
    createEffect,
    createResource,
    createSignal,
    Match,
    on,
    onCleanup,
    Switch,
    type Component
} from 'solid-js';
import type {
    PluginHistogramState,
    PluginInspectorDataClient,
    PluginSectionTarget
} from '../../../../lib/pluginInspector';
import { Button } from '../../../ui/Button';
import { PluginHistogramChart } from './PluginHistogramChart';

const POLL_LIMIT = 15;

interface HistogramRequest {
    thumbnail: string;
    target: PluginSectionTarget;
    client: PluginInspectorDataClient;
}

/** Requests the selected thumbnail's approved computation and displays its current result. */
export const PluginInspectorHistogram: Component<{
    thumbnail: string;
    target: PluginSectionTarget;
    client: PluginInspectorDataClient;
}> = properties => {
    const [checks, setChecks] = createSignal(0);
    let panel: HTMLDivElement | undefined;
    const [resource, { refetch }] = createResource<
        PluginHistogramState | null,
        HistogramRequest,
        boolean
    >(
        () => ({
            thumbnail: properties.thumbnail,
            target: properties.target,
            client: properties.client
        }),
        ({ target, client }, information) =>
            client.histogram(target, information.refetching === true).catch(() => null)
    );
    createEffect(
        on(
            () => properties.thumbnail,
            () => setChecks(0)
        )
    );
    createEffect(() => {
        if (resource.loading || resource()?.status !== 'pending' || checks() >= POLL_LIMIT) return;
        const scheduled = setTimeout(() => {
            setChecks(value => value + 1);
            void refetch(false);
        }, 1000);
        onCleanup(() => clearTimeout(scheduled));
    });
    const current = () => (resource.loading ? undefined : resource());
    const data = () => {
        const state = current();
        return state?.status === 'available' ? state.data : undefined;
    };
    const refresh = (calculate = false) => {
        setChecks(0);
        void refetch(calculate);
    };

    return (
        <div
            ref={panel}
            class="plugin-inspector-histogram"
            role="group"
            aria-label="Image histogram"
            tabIndex={-1}
        >
            <Switch>
                <Match when={data()}>
                    {histogram => <PluginHistogramChart histogram={histogram()} />}
                </Match>
                <Match when={current()?.status === 'readyToCalculate'}>
                    <Button
                        size="xs"
                        variant="outline"
                        onClick={event => {
                            if (event.detail === 0) panel?.focus();
                            refresh(true);
                        }}
                    >
                        Calculate histogram
                    </Button>
                </Match>
                <Match when={current()?.status === 'failed'}>
                    <p role="status">The worker could not calculate this histogram.</p>
                </Match>
                <Match when={current()?.status === 'needsPreview'}>
                    <p role="status">The image thumbnail is not ready.</p>
                    <Button size="xs" variant="outline" onClick={() => refresh()}>
                        Refresh status
                    </Button>
                </Match>
                <Match when={current()?.status === 'runtimeUnavailable'}>
                    <p role="status">The plugin worker is unavailable.</p>
                </Match>
                <Match when={current() === null}>
                    <p role="status">Could not load the histogram.</p>
                    <Button size="xs" variant="outline" onClick={() => refresh()}>
                        Retry
                    </Button>
                </Match>
                <Match when={checks() >= POLL_LIMIT && current()?.status === 'pending'}>
                    <p role="status">The histogram is still queued or running.</p>
                    <Button size="xs" variant="outline" onClick={() => refresh()}>
                        Refresh status
                    </Button>
                </Match>
                <Match when={resource.loading || current()?.status === 'pending'}>
                    <p role="status">
                        {resource.latest?.status === 'pending'
                            ? 'Calculating histogram…'
                            : 'Loading histogram…'}
                    </p>
                </Match>
            </Switch>
        </div>
    );
};
