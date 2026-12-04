import { cleanup, fireEvent, render, screen, waitFor } from '@solidjs/testing-library';
import { afterEach, expect, it, vi } from 'vitest';
import type { ImportPairingStatus } from '../../../lib/externalImport';
import { IntegrationsPanel } from './IntegrationsPanel';

afterEach(() => {
    cleanup();
    vi.useRealTimers();
});

it('starts the API only on explicit action and removes connection details when stopped', async () => {
    const endpoint = {
        url: 'https://127.0.0.1:49152',
        publicKeySha256: 'public-fingerprint',
        certificateDer: 'public-certificate'
    };
    const status = vi.fn().mockResolvedValue({ available: true, endpoint: null });
    const start = vi.fn().mockResolvedValue(endpoint);
    const stop = vi.fn().mockResolvedValue(undefined);
    const pairing = {
        copyInvitation: vi.fn(),
        status: vi
            .fn()
            .mockResolvedValue({ catalogId: 'catalog', pending: [], clients: [], roots: [] }),
        approve: vi.fn(),
        reject: vi.fn(),
        revoke: vi.fn()
    };
    render(() => <IntegrationsPanel externalImport={{ status, start, stop, pairing }} />);
    const enable = await screen.findByRole('button', { name: 'Turn on connections' });
    expect(start).not.toHaveBeenCalled();
    fireEvent.click(enable);
    const details = (await screen.findByText('Connection details')).closest('details');
    expect(details?.open).toBe(false);
    fireEvent.click(screen.getByText('Connection details'));
    expect(details?.open).toBe(true);
    await screen.findByText(endpoint.url);
    expect(screen.getByText(endpoint.publicKeySha256)).toBeDefined();
    fireEvent.click(screen.getByRole('button', { name: 'Turn off connections' }));
    await screen.findByRole('button', { name: 'Turn on connections' });
    expect(screen.queryByText(endpoint.url)).toBeNull();
    expect(stop).toHaveBeenCalledOnce();
});

it('requires an explicit scope and root before approving an importer', async () => {
    const endpoint = {
        url: 'https://127.0.0.1:49152',
        publicKeySha256: 'digest',
        certificateDer: 'certificate'
    };
    const status = vi.fn().mockResolvedValue({ available: true, endpoint });
    const catalog = {
        catalogId: 'catalog',
        pending: [
            { id: 'browser', clientName: 'Browser', requestedScopes: ['folders.read', 'tags.read'] }
        ],
        clients: [{ id: 'old', clientName: 'Old browser', scopes: ['tags.read'], rootIds: [] }],
        roots: [{ id: 'refs', name: 'References', path: '/references' }]
    };
    const pairing = {
        copyInvitation: vi.fn().mockResolvedValue(Math.floor(Date.now() / 1000) + 300),
        status: vi.fn().mockResolvedValue(catalog),
        approve: vi.fn().mockResolvedValue(undefined),
        reject: vi.fn().mockResolvedValue(undefined),
        revoke: vi.fn().mockResolvedValue(undefined)
    };
    render(() => (
        <IntegrationsPanel externalImport={{ status, start: vi.fn(), stop: vi.fn(), pairing }} />
    ));
    await screen.findByText('Browser');
    const approve = screen.getByRole<HTMLButtonElement>('button', { name: 'Approve' });
    expect(approve.disabled).toBe(true);
    fireEvent.click(
        screen.getByRole('checkbox', { name: 'View selected folders and their subfolders' })
    );
    expect(approve.disabled).toBe(true);
    fireEvent.click(screen.getByRole('checkbox', { name: /References/ }));
    fireEvent.click(approve);
    await screen.findByText(/Request approved/);
    expect(pairing.approve).toHaveBeenCalledWith({
        requestId: 'browser',
        catalogId: 'catalog',
        scopes: ['folders.read'],
        rootIds: ['refs']
    });
    const revoke = screen.getByRole<HTMLButtonElement>('button', { name: 'Revoke access' });
    await waitFor(() => expect(revoke.disabled).toBe(false));
    fireEvent.click(revoke);
    await screen.findByText(/Application access revoked/);
    expect(pairing.revoke).toHaveBeenCalledWith('catalog', 'old');
});

it('finds requests automatically while preserving in-progress explicit choices', async () => {
    vi.useFakeTimers();
    const endpoint = {
        url: 'https://127.0.0.1:49152',
        publicKeySha256: 'digest',
        certificateDer: 'certificate'
    };
    const catalog: ImportPairingStatus = {
        catalogId: 'catalog',
        pending: [],
        clients: [],
        roots: [{ id: 'refs', name: 'References', path: '/references' }]
    };
    const pairing = {
        copyInvitation: vi.fn(async () => Math.ceil(Date.now() / 1000) + 300),
        status: vi.fn(async () => structuredClone(catalog)),
        approve: vi.fn(async () => {
            catalog.pending = [];
        }),
        reject: vi.fn(),
        revoke: vi.fn()
    };
    const status = vi.fn().mockResolvedValue({ available: true, endpoint });
    render(() => (
        <IntegrationsPanel externalImport={{ status, start: vi.fn(), stop: vi.fn(), pairing }} />
    ));
    await vi.advanceTimersByTimeAsync(0);
    fireEvent.click(screen.getByRole('button', { name: 'Copy invitation' }));
    await vi.advanceTimersByTimeAsync(0);
    expect(screen.getByText('Waiting for a connection request…')).toBeTruthy();
    catalog.pending = [{ id: 'browser', clientName: 'Browser', requestedScopes: ['folders.read'] }];
    await vi.advanceTimersByTimeAsync(2000);
    expect(screen.getByText('Browser')).toBeTruthy();
    expect(screen.getByText('A connection request is ready to review.')).toBeTruthy();
    fireEvent.click(
        screen.getByRole('checkbox', { name: 'View selected folders and their subfolders' })
    );
    fireEvent.click(screen.getByRole('checkbox', { name: /References/ }));
    await vi.advanceTimersByTimeAsync(2000);
    const approve = screen.getByRole<HTMLButtonElement>('button', { name: 'Approve' });
    expect(approve.disabled).toBe(false);
    const staleSnapshot = structuredClone(catalog);
    let finishOldPoll!: (snapshot: ImportPairingStatus) => void;
    pairing.status.mockImplementationOnce(
        () =>
            new Promise(resolve => {
                finishOldPoll = resolve;
            })
    );
    await vi.advanceTimersByTimeAsync(2000);
    fireEvent.click(approve);
    await vi.advanceTimersByTimeAsync(0);
    expect(pairing.approve).toHaveBeenCalledExactlyOnceWith({
        requestId: 'browser',
        catalogId: 'catalog',
        scopes: ['folders.read'],
        rootIds: ['refs']
    });
    finishOldPoll(staleSnapshot);
    await vi.advanceTimersByTimeAsync(0);
    expect(screen.queryByText('Browser')).toBeNull();
    expect(
        screen.getByText('Waiting for approved applications to finish connecting…')
    ).toBeTruthy();
    catalog.clients = [
        { id: 'another-request', clientName: 'Browser', scopes: ['tags.read'], rootIds: [] }
    ];
    await vi.advanceTimersByTimeAsync(2000);
    expect(
        screen.getByText('Waiting for approved applications to finish connecting…')
    ).toBeTruthy();
    catalog.clients.push({
        id: 'browser',
        clientName: 'Browser',
        scopes: ['folders.read'],
        rootIds: ['refs']
    });
    await vi.advanceTimersByTimeAsync(2000);
    expect(
        screen.queryByText('Waiting for approved applications to finish connecting…')
    ).toBeNull();
    expect(screen.getAllByRole('button', { name: 'Revoke access' })).toHaveLength(2);
    const calls = pairing.status.mock.calls.length;
    await vi.advanceTimersByTimeAsync(10000);
    expect(pairing.status).toHaveBeenCalledTimes(calls);
});

it('offers a new invitation after expiry and stops checks when the panel closes', async () => {
    vi.useFakeTimers();
    const endpoint = {
        url: 'https://127.0.0.1:49152',
        publicKeySha256: 'digest',
        certificateDer: 'certificate'
    };
    const pairing = {
        copyInvitation: vi.fn(async () => Math.ceil(Date.now() / 1000) + 3),
        status: vi
            .fn()
            .mockResolvedValue({ catalogId: 'catalog', pending: [], clients: [], roots: [] }),
        approve: vi.fn(),
        reject: vi.fn(),
        revoke: vi.fn()
    };
    const status = vi.fn().mockResolvedValue({ available: true, endpoint });
    const view = render(() => (
        <IntegrationsPanel externalImport={{ status, start: vi.fn(), stop: vi.fn(), pairing }} />
    ));
    await vi.advanceTimersByTimeAsync(0);
    fireEvent.click(screen.getByRole('button', { name: 'Copy invitation' }));
    await vi.advanceTimersByTimeAsync(5000);
    expect(screen.getByText(/This invitation expired/)).toBeTruthy();
    const calls = pairing.status.mock.calls.length;
    await vi.advanceTimersByTimeAsync(5000);
    expect(pairing.status).toHaveBeenCalledTimes(calls);
    fireEvent.click(screen.getByRole('button', { name: 'Copy new invitation' }));
    await vi.advanceTimersByTimeAsync(0);
    expect(pairing.copyInvitation).toHaveBeenCalledTimes(2);
    view.unmount();
    await vi.advanceTimersByTimeAsync(2000);
    expect(pairing.status).toHaveBeenCalledTimes(calls);
});
