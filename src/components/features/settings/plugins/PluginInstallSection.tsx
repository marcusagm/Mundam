import { createSignal, createUniqueId, Show, type JSX, type ParentComponent } from 'solid-js';
import type { PluginPackageReview as PackageReview, PluginSettings } from '../../../../lib/plugins';
import { Button } from '../../../ui/Button';
import { SectionGroup } from '../../../ui/SectionGroup';
import { PluginPackageReview } from './PluginPackageReview';
import { PluginInstallCompletion, type PluginInstallNotice } from './PluginInstallCompletion';

/** Keeps package selection first and exposes publisher trust on demand. */
export const PluginInstallSection: ParentComponent<{
    busy: boolean;
    failure: string;
    review?: PackageReview;
    notice?: PluginInstallNotice;
    settings: PluginSettings;
    followUp?: JSX.Element;
    onChoose(): void;
    onInstall(reviewId: string): void;
    onTrustPublisher(reviewId: string): void;
    onReviewPermissions(pluginId: string): void;
    onCancel(review: PackageReview): void;
}> = properties => {
    const [publisherTrustOpen, setPublisherTrustOpen] = createSignal(false);
    const publisherTrustId = createUniqueId();
    return (
        <>
            <SectionGroup
                title="Install plugin"
                description="Choose a signed package to review its publisher and permissions."
            >
                <div class="plugin-settings-section">
                    <div class="plugin-settings-actions">
                        <Button
                            size="sm"
                            variant="primary"
                            disabled={properties.busy}
                            onClick={() => properties.onChoose()}
                        >
                            Choose plugin package
                        </Button>
                        <Button
                            size="sm"
                            variant="outline"
                            aria-expanded={publisherTrustOpen()}
                            aria-controls={publisherTrustId}
                            onClick={() => setPublisherTrustOpen(open => !open)}
                        >
                            Publisher trust
                        </Button>
                    </div>
                    <Show when={properties.failure}>
                        <p role="alert">{properties.failure}</p>
                    </Show>
                    <Show when={properties.review} keyed>
                        {review => (
                            <PluginPackageReview
                                review={review}
                                busy={properties.busy}
                                onInstall={id => properties.onInstall(id)}
                                onTrustPublisher={id => properties.onTrustPublisher(id)}
                                onCancel={() => properties.onCancel(review)}
                            />
                        )}
                    </Show>
                    <Show when={properties.notice} keyed>
                        {notice => (
                            <PluginInstallCompletion
                                notice={notice}
                                settings={properties.settings}
                                busy={properties.busy}
                                onReview={pluginId => properties.onReviewPermissions(pluginId)}
                            />
                        )}
                    </Show>
                    {properties.followUp}
                </div>
            </SectionGroup>
            <div id={publisherTrustId} hidden={!publisherTrustOpen()}>
                {properties.children}
            </div>
        </>
    );
};
