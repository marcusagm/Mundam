import { cleanup, fireEvent, render, screen } from '@solidjs/testing-library';
import { createSignal, Show } from 'solid-js';
import { afterEach, expect, it, vi } from 'vitest';
import type { PluginInspectorDataClient } from '../../../../lib/pluginInspector';
import { InputProvider } from '../../../../core/input';
import { PluginInspectorHistogram } from './PluginInspectorHistogram';

vi.mock('../../../../lib/api', () => ({ invokeCommand: vi.fn().mockResolvedValue(null) }));

afterEach(cleanup);

it('requests computation for the selected image and exposes exact RGB counts to the slider', async () => {
    const channel = (level: number) =>
        Array.from({ length: 256 }, (_, index) => Number(index === level));
    const histogram = vi
        .fn<PluginInspectorDataClient['histogram']>()
        .mockResolvedValueOnce({ status: 'readyToCalculate' })
        .mockResolvedValueOnce({
            status: 'available',
            data: { width: 1, height: 1, red: channel(10), green: channel(20), blue: channel(30) }
        })
        .mockResolvedValue({ status: 'needsPreview' });
    const [selected, setSelected] = createSignal('one');
    render(() => (
        <InputProvider>
            <Show when={selected()} keyed>
                {assetId => (
                    <PluginInspectorHistogram
                        thumbnail={`${assetId}.webp`}
                        target={{
                            assetId,
                            packageRevision: 'ab'.repeat(32),
                            pluginId: 'org.example.image-histogram',
                            sectionId: 'histogram'
                        }}
                        client={{ load: vi.fn(), save: vi.fn(), histogram }}
                    />
                )}
            </Show>
        </InputProvider>
    ));

    fireEvent.click(await screen.findByRole('button', { name: 'Calculate histogram' }));
    expect(histogram).toHaveBeenLastCalledWith(expect.objectContaining({ assetId: 'one' }), true);
    const slider = await screen.findByRole('slider', { name: 'Intensity level' });
    fireEvent.input(slider, { target: { value: '10' } });
    expect(slider.getAttribute('aria-valuetext')).toBe('10 of 255. Red 1, Green 0, Blue 0');

    setSelected('two');
    expect(screen.queryByRole('slider')).toBeNull();
    expect(await screen.findByText('The image thumbnail is not ready.')).toBeTruthy();
    expect(histogram).toHaveBeenLastCalledWith(expect.objectContaining({ assetId: 'two' }), false);
});
