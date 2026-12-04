import { cleanup, fireEvent, screen, waitFor } from '@solidjs/testing-library';
import { afterEach, expect, it, vi } from 'vitest';
import type { PluginSettings } from '../../../../lib/plugins';
import { fingerprint, installedPlugin, renderPanel, review } from './pluginPanelTestSupport';

vi.mock('../../../../core/input', () => ({
    useInput: () => ({ pushScope: vi.fn(), popScope: vi.fn() }),
    SCOPE_PRIORITIES: { editing: 1 }
}));

afterEach(cleanup);

it('offers catalog consent beside the completed installation and keeps cancel reversible', async () => {
    const state: PluginSettings = {
        publishers: [{ namespace: review.publisher, fingerprint, revoked: false }],
        installed: [],
        safeMode: false
    };
    const client = renderPanel({
        load: async () => ({ ...state }),
        choose: vi.fn().mockResolvedValue(review),
        install: vi.fn(async () => {
            state.installed = [installedPlugin];
            return installedPlugin;
        }),
        reviewActivation: vi.fn().mockResolvedValue({
            reviewId: 'catalog-consent',
            name: review.name,
            version: review.version,
            requiredPermissions: ['selection.read'],
            optionalPermissions: ['assetPreview.read']
        }),
        enable: vi.fn(async () => {
            state.installed = [{ ...installedPlugin, enabled: true, approved: true }];
        })
    });
    fireEvent.click(await screen.findByRole('button', { name: 'Choose plugin package' }));
    fireEvent.click(await screen.findByRole('button', { name: 'Install disabled' }));
    const reviewPermissions = await screen.findByRole<HTMLButtonElement>('button', {
        name: 'Review permissions'
    });
    const section = reviewPermissions.closest('section');
    expect(section?.textContent).toContain('Review example is installed.');
    expect(client.reviewActivation).not.toHaveBeenCalled();
    await waitFor(() => expect(reviewPermissions.disabled).toBe(false));
    fireEvent.click(reviewPermissions);
    const cancel = await screen.findByRole<HTMLButtonElement>('button', {
        name: 'Cancel activation'
    });
    await waitFor(() => expect(cancel.disabled).toBe(false));
    expect(cancel.closest('section')).toBe(section);
    expect(client.enable).not.toHaveBeenCalled();
    fireEvent.click(cancel);
    expect(client.discard).toHaveBeenCalledWith('catalog-consent');
    fireEvent.click(await screen.findByRole('button', { name: 'Review permissions' }));
    const approve = await screen.findByRole<HTMLButtonElement>('button', {
        name: 'Approve and enable'
    });
    await waitFor(() => expect(approve.disabled).toBe(false));
    fireEvent.click(approve);
    expect(await screen.findByText('Plugin enabled for this catalog.')).toBeTruthy();
    expect(client.enable).toHaveBeenCalledExactlyOnceWith('catalog-consent', []);
});

it('offers version changes for review and submits the update and rollback tickets', async () => {
    const updated = {
        ...installedPlugin,
        version: '1.1.0',
        packageRevision: 'revision-2',
        rollbackVersion: '1.0.0'
    };
    const state: PluginSettings = {
        safeMode: false,
        publishers: [{ namespace: review.publisher, fingerprint, revoked: false }],
        installed: [installedPlugin]
    };
    const client = renderPanel({
        load: async () => ({ ...state }),
        choose: vi.fn().mockResolvedValue({
            ...review,
            reviewId: 'update-ticket',
            version: updated.version,
            replacement: {
                kind: 'update',
                currentVersion: '1.0.0',
                addedPermissions: ['assetData.own.write'],
                removedPermissions: []
            }
        }),
        reviewRollback: vi.fn().mockResolvedValue({
            ...review,
            reviewId: 'rollback-ticket',
            replacement: {
                kind: 'rollback',
                currentVersion: '1.1.0',
                addedPermissions: [],
                removedPermissions: ['assetData.own.write']
            }
        }),
        install: vi.fn(async reviewId => {
            const result =
                reviewId === 'update-ticket'
                    ? updated
                    : { ...installedPlugin, packageRevision: 'revision-3' };
            state.installed = [result];
            return result;
        })
    });
    fireEvent.click(await screen.findByRole('button', { name: 'Choose plugin package' }));
    const update = await screen.findByRole<HTMLButtonElement>('button', {
        name: 'Update and disable'
    });
    await waitFor(() => expect(update.disabled).toBe(false));
    expect(screen.getByText('New or newly required permissions')).toBeTruthy();
    expect(client.install).not.toHaveBeenCalled();
    fireEvent.click(update);
    const rollBack = await screen.findByRole<HTMLButtonElement>('button', {
        name: 'Review rollback to 1.0.0'
    });
    await waitFor(() => expect(rollBack.disabled).toBe(false));
    fireEvent.click(rollBack);
    const restore = await screen.findByRole<HTMLButtonElement>('button', {
        name: 'Restore and disable'
    });
    await waitFor(() => expect(restore.disabled).toBe(false));
    expect(screen.getByText('Removed permissions')).toBeTruthy();
    fireEvent.click(restore);
    await screen.findByText('Review example 1.0.0 is installed and disabled in all catalogs.');
    expect(client.reviewRollback).toHaveBeenCalledExactlyOnceWith(installedPlugin.id);
    expect(client.install).toHaveBeenNthCalledWith(1, 'update-ticket');
    expect(client.install).toHaveBeenNthCalledWith(2, 'rollback-ticket');
});

it('requires explicit removal confirmation for the displayed package revision', async () => {
    const state: PluginSettings = {
        safeMode: true,
        publishers: [{ namespace: review.publisher, fingerprint, revoked: true }],
        installed: [installedPlugin]
    };
    const client = renderPanel({
        load: async () => ({ ...state }),
        remove: vi.fn(async () => {
            state.installed = [];
        })
    });
    const openRemoval = await screen.findByRole('button', { name: 'Remove plugin' });
    fireEvent.click(openRemoval);
    expect(client.remove).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('button', { name: 'Cancel removal' }));
    expect(screen.queryByRole('button', { name: 'Confirm removal' })).toBeNull();
    fireEvent.click(openRemoval);
    fireEvent.click(screen.getByRole('button', { name: 'Confirm removal' }));
    await screen.findByText('No installed plugins.');
    expect(client.remove).toHaveBeenCalledExactlyOnceWith(
        installedPlugin.id,
        installedPlugin.packageRevision
    );
});
