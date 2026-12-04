import { cleanup, fireEvent, screen, waitFor, within } from '@solidjs/testing-library';
import { afterEach, expect, it, vi } from 'vitest';
import type { PluginSettings } from '../../../../lib/plugins';
import { fingerprint, installedPlugin, renderPanel, review } from './pluginPanelTestSupport';

vi.mock('../../../../core/input', () => ({
    useInput: () => ({ pushScope: vi.fn(), popScope: vi.fn() }),
    SCOPE_PRIORITIES: { editing: 1 }
}));

afterEach(cleanup);

it('refreshes worker activity and translates safe diagnostic categories', async () => {
    const workerActivity = vi
        .fn()
        .mockRejectedValueOnce(new Error('private path'))
        .mockResolvedValue({
            runtime: 'safe_mode',
            workers: [
                {
                    pluginId: review.pluginId,
                    workerId: 'histogram',
                    queued: 1,
                    running: 0,
                    retrying: 2,
                    completed: 3,
                    failed: 4,
                    obsolete: 5,
                    lastIssue: 'resource_limit'
                }
            ]
        });
    renderPanel({ workerActivity });
    await screen.findByText('Could not load worker activity. Refresh to try again.');
    expect(screen.queryByText('private path')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Refresh worker activity' }));
    expect(await screen.findByText('Worker execution is paused in safe mode.')).toBeTruthy();
    const workers = screen.getByRole('list', { name: 'Plugin workers' });
    expect(within(workers).getByText('The worker exceeded its processing limits.')).toBeTruthy();
    expect(within(workers).getByText('Waiting to retry').nextElementSibling?.textContent).toBe('2');
    expect(within(workers).getByText('Failed').nextElementSibling?.textContent).toBe('4');
});

it('keeps annotation export accessible when the plugin registry cannot load', async () => {
    const client = renderPanel({ load: vi.fn().mockRejectedValue(new Error('Unavailable')) });
    await screen.findByText('Could not load plugin settings.');
    fireEvent.click(screen.getByRole('button', { name: 'Export plugin annotations' }));
    expect(client.exportAnnotations).toHaveBeenCalledOnce();
});

it('requires independent publisher confirmation and a separate revocation confirmation', async () => {
    const state: PluginSettings = { publishers: [], installed: [], safeMode: false };
    const client = renderPanel({
        load: async () => ({ ...state }),
        trust: vi.fn(async (namespace, value) => {
            state.publishers = [{ namespace, fingerprint: value, revoked: false }];
        }),
        revoke: vi.fn(async () => {
            state.publishers = [{ namespace: 'org.example', fingerprint, revoked: true }];
        })
    });
    const publishers = await screen.findByRole('button', { name: 'Publisher trust' });
    expect(publishers.getAttribute('aria-expanded')).toBe('false');
    expect(screen.queryByRole('textbox', { name: 'Publisher namespace' })).toBeNull();
    fireEvent.click(publishers);
    expect(publishers.getAttribute('aria-expanded')).toBe('true');
    const trust = screen.getByRole<HTMLButtonElement>('button', { name: 'Trust publisher' });
    fireEvent.input(screen.getByRole('textbox', { name: 'Publisher namespace' }), {
        target: { value: 'org.example' }
    });
    fireEvent.input(screen.getByRole('textbox', { name: 'SHA-256 fingerprint' }), {
        target: { value: fingerprint }
    });
    expect(trust.disabled).toBe(true);
    fireEvent.click(
        screen.getByRole('checkbox', { name: 'I verified this publisher identity independently' })
    );
    expect(trust.disabled).toBe(false);
    fireEvent.click(trust);
    await screen.findByText('Publisher trusted.');
    expect(client.trust).toHaveBeenCalledWith('org.example', fingerprint);
    const revoke = await screen.findByRole<HTMLButtonElement>('button', { name: 'Revoke trust' });
    await waitFor(() => expect(revoke.disabled).toBe(false));
    fireEvent.click(revoke);
    expect(client.revoke).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('button', { name: 'Confirm revocation' }));
    await screen.findByText('Revoked');
    expect(client.revoke).toHaveBeenCalledWith('org.example', fingerprint);
});

it('reviews permissions and passes only the backend review ID to installation', async () => {
    const load = vi
        .fn()
        .mockResolvedValueOnce({ publishers: [], installed: [], safeMode: false })
        .mockResolvedValue({ publishers: [], installed: [installedPlugin], safeMode: false });
    const client = renderPanel({
        load,
        choose: vi.fn().mockResolvedValue({ ...review, experimentalWorkerId: 'read-preview' }),
        install: vi.fn().mockResolvedValue(installedPlugin)
    });
    fireEvent.click(await screen.findByRole('button', { name: 'Choose plugin package' }));
    await screen.findByRole('region', { name: review.name });
    expect(screen.getByText('Save its own fields on the selected asset')).toBeTruthy();
    expect(screen.getByText('Contains experimental worker read-preview.')).toBeTruthy();
    expect(client.install).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('button', { name: 'Install disabled' }));
    await screen.findByText('Disabled');
    expect(client.install).toHaveBeenCalledExactlyOnceWith('opaque-review');
});

it('blocks incompatible packages and discards a cancelled compatible review', async () => {
    const choose = vi
        .fn()
        .mockResolvedValueOnce({ ...review, compatible: false, reviewId: null })
        .mockResolvedValueOnce(review);
    const client = renderPanel({ choose });
    const select = await screen.findByRole('button', { name: 'Choose plugin package' });
    fireEvent.click(select);
    await screen.findByText('This package is incompatible with this host.');
    expect(screen.queryByRole('button', { name: 'Install disabled' })).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Cancel review' }));
    expect(client.discard).not.toHaveBeenCalled();
    fireEvent.click(select);
    await screen.findByRole('button', { name: 'Install disabled' });
    fireEvent.click(screen.getByRole('button', { name: 'Cancel review' }));
    await waitFor(() => expect(client.discard).toHaveBeenCalledExactlyOnceWith('opaque-review'));
    expect(client.install).not.toHaveBeenCalled();
});

it('shows a single refusal beside the package picker', async () => {
    const choose = vi.fn().mockRejectedValueOnce(new Error('Untrusted publisher'));
    const client = renderPanel({ choose });
    const picker = await screen.findByRole('button', { name: 'Choose plugin package' });
    fireEvent.click(picker);
    const message = await screen.findByRole('alert');
    expect(message.textContent).toContain(
        'Check the signature and whether the publisher is blocked.'
    );
    expect(
        within(message.closest('section') as HTMLElement).getByText('Install plugin')
    ).toBeTruthy();
    expect(screen.getAllByRole('alert')).toHaveLength(1);
    expect(client.install).not.toHaveBeenCalled();
});

it('shows a new publisher before trust and requires a separate install confirmation', async () => {
    const candidate = {
        ...review,
        publisherTrusted: false,
        reviewId: null,
        publisherTrustReviewId: 'trust-ticket'
    };
    const client = renderPanel({
        choose: vi.fn().mockResolvedValue(candidate),
        trustReviewedPublisher: vi.fn().mockResolvedValue(review)
    });
    const picker = await screen.findByRole('button', { name: 'Choose plugin package' });
    fireEvent.click(picker);
    const first = await screen.findByRole('region', { name: review.name });
    expect(within(first).getByText(fingerprint)).toBeTruthy();
    expect(within(first).queryByRole('button', { name: 'Install disabled' })).toBeNull();
    fireEvent.click(within(first).getByRole('button', { name: 'Cancel review' }));
    expect(client.discard).toHaveBeenCalledWith('trust-ticket');
    expect(client.trustReviewedPublisher).not.toHaveBeenCalled();

    fireEvent.click(picker);
    const second = await screen.findByRole('region', { name: review.name });
    const trust = within(second).getByRole<HTMLButtonElement>('button', {
        name: 'Trust publisher and continue'
    });
    expect(trust.disabled).toBe(true);
    fireEvent.click(
        within(second).getByRole('checkbox', {
            name: 'I verified this publisher identity independently'
        })
    );
    fireEvent.click(trust);
    expect(await screen.findByRole('button', { name: 'Install disabled' })).toBeTruthy();
    expect(client.trustReviewedPublisher).toHaveBeenCalledExactlyOnceWith('trust-ticket');
    expect(client.install).not.toHaveBeenCalled();
});

it('requires approval before enabling and only submits selected optional permissions', async () => {
    const state: PluginSettings = {
        safeMode: false,
        publishers: [{ namespace: review.publisher, fingerprint, revoked: false }],
        installed: [installedPlugin]
    };
    const client = renderPanel({
        load: async () => ({ ...state }),
        reviewActivation: vi.fn().mockResolvedValue({
            reviewId: 'catalog-consent',
            name: review.name,
            version: review.version,
            requiredPermissions: ['selection.read'],
            optionalPermissions: [
                'assetPreview.read',
                'worker.thumbnailPublished',
                'assetData.own.write'
            ],
            experimentalWorkerId: 'read-preview'
        }),
        enable: vi.fn(async () => {
            state.installed = [{ ...installedPlugin, enabled: true, approved: true }];
        })
    });
    fireEvent.click(await screen.findByRole('button', { name: 'Enable in this catalog' }));
    const approve = await screen.findByRole<HTMLButtonElement>('button', {
        name: 'Approve and enable'
    });
    expect(screen.getByText('Required permissions')).toBeTruthy();
    expect(screen.getByText('Contains experimental worker read-preview.')).toBeTruthy();
    expect(client.enable).not.toHaveBeenCalled();
    const optional = screen.getByRole('checkbox', {
        name: 'Read the generated preview of the selected image'
    });
    expect(optional.getAttribute('aria-checked')).toBe('false');
    const background = screen.getByRole('checkbox', {
        name: /Run in the background on newly generated image thumbnails/
    });
    expect(background.getAttribute('aria-checked')).toBe('false');
    await waitFor(() => expect(approve.disabled).toBe(false));
    fireEvent.click(optional);
    fireEvent.click(approve);
    await screen.findByText('Enabled');
    expect(client.enable).toHaveBeenCalledExactlyOnceWith('catalog-consent', ['assetPreview.read']);
});

it('pauses approved plugins in safe mode and allows permission revocation', async () => {
    const state: PluginSettings = {
        safeMode: true,
        publishers: [{ namespace: review.publisher, fingerprint, revoked: false }],
        installed: [{ ...installedPlugin, approved: true }]
    };
    const client = renderPanel({
        load: async () => ({ ...state }),
        disable: vi.fn(async () => {
            state.installed = [installedPlugin];
        })
    });
    await screen.findByText('Paused in safe mode');
    expect(screen.queryByRole('button', { name: 'Enable in this catalog' })).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Disable in this catalog' }));
    await screen.findByText('Disabled');
    expect(client.disable).toHaveBeenCalledExactlyOnceWith(installedPlugin.id);
});
