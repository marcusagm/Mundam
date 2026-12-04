import { createResource, createSignal, onCleanup, Show, untrack, type Component } from 'solid-js';
import type {
    InstalledPlugin,
    PluginActivationReview,
    PluginPackageReview as PackageReview,
    PluginPermission,
    PluginSettingsClient
} from '../../../../lib/plugins';
import { Button } from '../../../ui/Button';
import { SectionGroup } from '../../../ui/SectionGroup';
import { PluginInstallSection } from './PluginInstallSection';
import { PluginActivationStep } from './PluginActivationStep';
import type { PluginInstallNotice } from './PluginInstallCompletion';
import { PluginDataSection } from './PluginDataSection';
import { InstalledPluginList } from './InstalledPluginList';
import { PluginPublisherSection } from './PluginPublisherSection';
import { PluginWorkerActivitySection } from './PluginWorkerActivitySection';
import { createPluginPanelAction } from './createPluginPanelAction';
import './plugins-panel.css';

/** Reviews and installs locally signed packages through an injectable settings client. */
export const PluginsPanel: Component<{ client: PluginSettingsClient }> = properties => {
    const [settings, { refetch }] = createResource(() =>
        properties.client.load().catch(() => null)
    );
    const [review, setReview] = createSignal<PackageReview>();
    const [activation, setActivation] = createSignal<PluginActivationReview>();
    const [installNotice, setInstallNotice] = createSignal<PluginInstallNotice>();
    const [activationAtInstall, setActivationAtInstall] = createSignal(false);
    const {
        busy,
        status,
        setStatus,
        failure,
        packageFailure,
        setPackageFailure,
        activationFailure,
        setActivationFailure,
        runAction
    } = createPluginPanelAction();
    let disposed = false;
    const packageTicket = (pending?: PackageReview) =>
        pending?.reviewId ?? pending?.publisherTrustReviewId;

    const discard = (reviewId: string | null | undefined) => {
        if (reviewId) void properties.client.discard(reviewId).catch(() => undefined);
    };

    onCleanup(() => {
        disposed = true;
        discard(packageTicket(review()));
        discard(untrack(activation)?.reviewId);
    });

    const cancelActivation = () => {
        discard(untrack(activation)?.reviewId);
        setActivation(undefined);
    };
    const clearPackageReview = () => {
        discard(packageTicket(untrack(review)));
        setReview(undefined);
    };
    const resetInstallFlow = () => {
        cancelActivation();
        setInstallNotice(undefined);
        setActivationAtInstall(false);
    };

    const choose = () =>
        runAction(
            async () => {
                resetInstallFlow();
                clearPackageReview();
                const chosen = await properties.client.choose();
                if (disposed) {
                    discard(packageTicket(chosen ?? undefined));
                    return;
                }
                setReview(chosen ?? undefined);
            },
            'Could not review this package. Check the signature and whether the publisher is blocked.',
            setPackageFailure
        );

    const trustReviewedPublisher = (ticket: string) =>
        runAction(
            async () => {
                const nextReview = await properties.client.trustReviewedPublisher(ticket);
                if (disposed) {
                    discard(packageTicket(nextReview));
                    return;
                }
                setReview(nextReview);
                await refetch();
            },
            'Could not confirm this publisher. Choose the package again to start a new review.',
            setPackageFailure
        );

    const install = (reviewId: string) =>
        runAction(
            async () => {
                const replacement = untrack(review)?.replacement;
                setReview(undefined);
                const installed = await properties.client.install(reviewId);
                if (disposed) return;
                setInstallNotice({
                    plugin: installed,
                    message: replacement
                        ? `${installed.name} ${installed.version} is installed and disabled in all catalogs.`
                        : `${installed.name} is installed.`
                });
                setActivationAtInstall(true);
                await refetch();
            },
            'Could not install this review. Choose the package again.',
            setPackageFailure
        );

    const reviewRollback = (pluginId: string) =>
        runAction(
            async () => {
                resetInstallFlow();
                clearPackageReview();
                const pending = await properties.client.reviewRollback(pluginId);
                if (disposed) {
                    discard(pending.reviewId);
                    return;
                }
                setReview(pending);
            },
            'Could not review the previous version. Check its compatibility and publisher trust.',
            setActivationFailure
        );

    const remove = (plugin: InstalledPlugin) =>
        runAction(
            async () => {
                resetInstallFlow();
                clearPackageReview();
                try {
                    await properties.client.remove(plugin.id, plugin.packageRevision);
                } finally {
                    await refetch();
                }
                setStatus(`${plugin.name} was removed from this profile.`);
            },
            'Could not remove this package. Review the installed version and try again.',
            setActivationFailure
        );

    const reviewActivation = (pluginId: string, atInstall = false) =>
        runAction(
            async () => {
                cancelActivation();
                setActivationAtInstall(atInstall);
                clearPackageReview();
                const pending = await properties.client.reviewActivation(pluginId);
                if (disposed) {
                    discard(pending.reviewId);
                    return;
                }
                setActivation(pending);
            },
            'Could not review these permissions. Check the package and publisher trust.',
            setActivationFailure
        );

    const enable = (reviewId: string, optionalPermissions: PluginPermission[]) =>
        runAction(
            async () => {
                setActivation(undefined);
                await properties.client.enable(reviewId, optionalPermissions);
                await refetch();
                const notice = untrack(installNotice);
                if (untrack(activationAtInstall) && notice) {
                    setInstallNotice({
                        ...notice,
                        enabled: true,
                        message: 'Plugin enabled for this catalog.'
                    });
                } else {
                    setStatus('Plugin enabled for this catalog.');
                }
            },
            'Could not enable this plugin. Review its permissions again.',
            setActivationFailure
        );

    const disable = (pluginId: string) =>
        runAction(
            async () => {
                resetInstallFlow();
                await properties.client.disable(pluginId);
                await refetch();
                setStatus('Plugin permissions revoked for this catalog.');
            },
            'Could not disable this plugin.',
            setActivationFailure
        );

    const activationStep = () => (
        <PluginActivationStep
            review={activation()}
            failure={activationFailure()}
            busy={busy()}
            onEnable={(id, permissions) => void enable(id, permissions)}
            onCancel={cancelActivation}
        />
    );

    return (
        <div class="settings-panel-content">
            <h2 class="settings-panel-title">Plugins</h2>
            <p class="settings-panel-description">
                Install a plugin from a signed package and manage which plugins can run in this
                catalog.
            </p>
            <Show
                when={settings()}
                fallback={
                    <Show
                        when={settings.loading}
                        fallback={
                            <div class="plugin-settings-actions">
                                <p role="alert">Could not load plugin settings.</p>
                                <Button size="sm" variant="outline" onClick={() => void refetch()}>
                                    Retry
                                </Button>
                            </div>
                        }
                    >
                        <p role="status">Loading plugin settings…</p>
                    </Show>
                }
            >
                {current => (
                    <>
                        <PluginInstallSection
                            busy={busy()}
                            failure={packageFailure()}
                            review={review()}
                            notice={
                                activationAtInstall() && activation() ? undefined : installNotice()
                            }
                            settings={current()}
                            followUp={<Show when={activationAtInstall()}>{activationStep()}</Show>}
                            onReviewPermissions={pluginId => void reviewActivation(pluginId, true)}
                            onChoose={() => void choose()}
                            onInstall={reviewId => void install(reviewId)}
                            onTrustPublisher={reviewId => void trustReviewedPublisher(reviewId)}
                            onCancel={clearPackageReview}
                        >
                            <PluginPublisherSection
                                publishers={current().publishers}
                                busy={busy()}
                                onTrust={(namespace, fingerprint) =>
                                    runAction(async () => {
                                        await properties.client.trust(namespace, fingerprint);
                                        setStatus('Publisher trusted.');
                                        await refetch();
                                    }, 'Could not trust this publisher. Check the identity and any existing registration.')
                                }
                                onRevoke={publisher =>
                                    runAction(async () => {
                                        await properties.client.revoke(
                                            publisher.namespace,
                                            publisher.fingerprint
                                        );
                                        setStatus('Publisher trust revoked.');
                                        await refetch();
                                    }, 'Could not revoke publisher trust.')
                                }
                            />
                        </PluginInstallSection>
                        <SectionGroup title="Installed plugins">
                            <div class="plugin-settings-section">
                                <InstalledPluginList
                                    settings={current()}
                                    busy={busy()}
                                    onReview={pluginId => void reviewActivation(pluginId)}
                                    onDisable={pluginId => void disable(pluginId)}
                                    onRollback={pluginId => void reviewRollback(pluginId)}
                                    onRemove={plugin => void remove(plugin)}
                                />
                                <Show when={!activationAtInstall()}>{activationStep()}</Show>
                            </div>
                        </SectionGroup>
                        <Show when={failure()}>
                            <p role="alert">{failure()}</p>
                        </Show>
                        <Show when={status()}>
                            <p role="status">{status()}</p>
                        </Show>
                        <PluginWorkerActivitySection
                            settings={current()}
                            load={() => properties.client.workerActivity()}
                        />
                    </>
                )}
            </Show>
            <PluginDataSection
                exportAnnotations={() => properties.client.exportAnnotations()}
                storedData={properties.client.storedData}
            />
        </div>
    );
};
