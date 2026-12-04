import { render } from '@solidjs/testing-library';
import { vi } from 'vitest';
import type { PluginPackageReview, PluginSettingsClient } from '../../../../lib/plugins';
import { PluginsPanel } from './PluginsPanel';

export const fingerprint = 'ab'.repeat(32);
export const review: PluginPackageReview = {
    reviewId: 'opaque-review',
    publisherTrusted: true,
    pluginId: 'org.example.review',
    name: 'Review example',
    description: 'Mark references as reviewed.',
    version: '1.0.0',
    license: 'MIT',
    publisher: 'org.example',
    publisherFingerprint: fingerprint,
    iconBase64: 'iVBORw0KGgo=',
    targets: [{ platform: 'all', architecture: 'all' }],
    requiredPermissions: ['selection.read', 'assetData.own.write'],
    optionalPermissions: [],
    compatible: true,
    replacement: null
};

export function renderPanel(overrides: Partial<PluginSettingsClient> = {}) {
    const client: PluginSettingsClient = {
        load: vi.fn().mockResolvedValue({ publishers: [], installed: [], safeMode: false }),
        workerActivity: vi.fn().mockResolvedValue({ runtime: 'available', workers: [] }),
        exportAnnotations: vi.fn().mockResolvedValue(null),
        storedData: { list: vi.fn(), review: vi.fn(), purge: vi.fn() },
        choose: vi.fn().mockResolvedValue(null),
        trustReviewedPublisher: vi.fn(),
        trust: vi.fn().mockResolvedValue(undefined),
        revoke: vi.fn().mockResolvedValue(undefined),
        install: vi.fn(),
        discard: vi.fn().mockResolvedValue(undefined),
        reviewActivation: vi.fn(),
        enable: vi.fn().mockResolvedValue(undefined),
        disable: vi.fn().mockResolvedValue(undefined),
        reviewRollback: vi.fn(),
        remove: vi.fn().mockResolvedValue(undefined),
        ...overrides
    };
    render(() => <PluginsPanel client={client} />);
    return client;
}

export const installedPlugin = {
    id: review.pluginId,
    publisher: review.publisher,
    name: review.name,
    version: review.version,
    enabled: false,
    approved: false,
    packageRevision: 'revision-1',
    rollbackVersion: null
};
