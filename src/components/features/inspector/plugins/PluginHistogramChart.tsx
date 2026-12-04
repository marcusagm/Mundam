import { createMemo, createSignal, For, type Component } from 'solid-js';
import type { PluginHistogram } from '../../../../lib/pluginInspector';

const channels = [
    { key: 'red', label: 'Red' },
    { key: 'green', label: 'Green' },
    { key: 'blue', label: 'Blue' }
] as const;
const plotHeight = 22;
const lastIntensity = 255;
const number = new Intl.NumberFormat();

/** Plots the native thumbnail's three series and exposes their exact counts by keyboard. */
export const PluginHistogramChart: Component<{ histogram: PluginHistogram }> = properties => {
    const [intensity, setIntensity] = createSignal(0);
    const maximum = createMemo(() =>
        Math.max(...channels.flatMap(channel => properties.histogram[channel.key]))
    );
    const counts = () =>
        channels
            .map(
                channel =>
                    `${channel.label} ${number.format(properties.histogram[channel.key][intensity()])}`
            )
            .join(', ');

    return (
        <figure class="plugin-histogram-chart">
            <figcaption>
                Thumbnail · {properties.histogram.width} × {properties.histogram.height} pixels
            </figcaption>
            <div class="plugin-histogram-scale" aria-hidden="true">
                <span>0</span>
                <span>Intensity</span>
                <span>255</span>
            </div>
            <For each={channels}>
                {channel => (
                    <div class="plugin-histogram-channel" aria-hidden="true">
                        <span>{channel.label}</span>
                        <svg viewBox={`0 0 256 ${plotHeight}`} preserveAspectRatio="none">
                            <polyline
                                class={`plugin-histogram-series plugin-histogram-${channel.key}`}
                                points={properties.histogram[channel.key]
                                    .map(
                                        (count, index) =>
                                            `${index},${plotHeight - 1 - (count / maximum()) * (plotHeight - 2)}`
                                    )
                                    .join(' ')}
                            />
                            <line
                                class="plugin-histogram-cursor"
                                x1={intensity()}
                                x2={intensity()}
                                y1="0"
                                y2={plotHeight}
                            />
                        </svg>
                    </div>
                )}
            </For>
            <label>
                Intensity level
                <input
                    type="range"
                    min="0"
                    max={lastIntensity}
                    value={intensity()}
                    aria-valuetext={`${intensity()} of ${lastIntensity}. ${counts()}`}
                    onInput={event => setIntensity(event.currentTarget.valueAsNumber)}
                />
            </label>
            <p>
                {intensity()} · {counts()}
            </p>
        </figure>
    );
};
