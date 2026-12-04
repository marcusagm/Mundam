import {
    createEffect,
    createMemo,
    createResource,
    createSignal,
    For,
    on,
    onCleanup,
    Show,
    type Component
} from 'solid-js';
import type { ExternalImportPairingClient } from '../../../lib/externalImport';
import { Button } from '../../ui/Button';
import { ImportConsentRequest, importScopeLabels } from './ImportConsentRequest';

// A claim must be redeemed within the server's five-minute invitation lifetime.
const MAX_CLAIM_WAIT_MS = 300_000;

/** Handles invitation sharing and the user's decision for each external client. */
export const ImportPairingPanel: Component<{
    pairing: ExternalImportPairingClient;
    disabled: boolean;
}> = properties => {
    const [catalog, { mutate, refetch }] = createResource(() =>
        properties.pairing.status().catch(() => null)
    );
    const [busy, setBusy] = createSignal(false);
    const [message, setMessage] = createSignal<{ text: string; failed: boolean }>();
    const [invitationExpiry, setInvitationExpiry] = createSignal<number>();
    const [invitationExpired, setInvitationExpired] = createSignal(false);
    const [awaitingClaims, setAwaitingClaims] = createSignal<{ id: string; until: number }[]>([]);
    const disabled = () => properties.disabled || busy() || catalog.loading;
    let readGeneration = 0;
    let checking = false;
    const refresh = () => {
        readGeneration++;
        return refetch();
    };
    const checkForRequests = async () => {
        if (disabled() || checking) return;
        const generation = readGeneration;
        checking = true;
        try {
            const snapshot = await properties.pairing.status();
            if (generation === readGeneration) mutate(snapshot);
        } catch {
            // Keep the last snapshot and let the next scheduled or manual refresh retry.
        } finally {
            checking = false;
        }
    };
    onCleanup(() => {
        readGeneration++;
    });
    createEffect(
        on(catalog, snapshot => {
            if (snapshot) {
                setAwaitingClaims(current =>
                    current.filter(
                        claim => !snapshot.clients.some(client => client.id === claim.id)
                    )
                );
            }
        })
    );
    const watching = createMemo(
        () => invitationExpiry() !== undefined || awaitingClaims().length > 0
    );
    createEffect(
        on(watching, active => {
            if (!active) return;
            const poll = setInterval(() => {
                setAwaitingClaims(current => current.filter(claim => claim.until > Date.now()));
                if (watching()) void checkForRequests();
            }, 2000);
            onCleanup(() => {
                clearInterval(poll);
                readGeneration++;
            });
        })
    );
    createEffect(() => {
        const expiresAt = invitationExpiry();
        if (expiresAt === undefined) return;
        const expiry = setTimeout(
            () => {
                setInvitationExpired(true);
                setInvitationExpiry(undefined);
            },
            Math.max(0, expiresAt * 1000 - Date.now())
        );
        onCleanup(() => clearTimeout(expiry));
    });

    const perform = async (
        action: () => Promise<void>,
        success: string,
        failure: string,
        reload = true
    ) => {
        if (disabled()) return;
        readGeneration++;
        setBusy(true);
        setMessage(undefined);
        try {
            await action();
            setMessage({ text: success, failed: false });
            if (reload) await refresh();
        } catch {
            setMessage({ text: failure, failed: true });
        } finally {
            setBusy(false);
        }
    };

    return (
        <div class="import-pairing-settings">
            <p>
                Copy an invitation, paste it into the application you want to connect, then review
                its request here.
            </p>
            <div class="import-pairing-buttons">
                <Button
                    size="sm"
                    variant="primary"
                    disabled={disabled()}
                    onClick={() =>
                        void perform(
                            async () => {
                                const expiresAt = await properties.pairing.copyInvitation();
                                setInvitationExpired(false);
                                setInvitationExpiry(expiresAt);
                            },
                            'Invitation copied. Paste it into the other application. Its request will appear here.',
                            'Could not copy a pairing invitation.',
                            false
                        )
                    }
                >
                    {invitationExpired() ? 'Copy new invitation' : 'Copy invitation'}
                </Button>
                <Button
                    size="sm"
                    variant="outline"
                    disabled={disabled()}
                    onClick={() => void refresh()}
                >
                    Check for requests
                </Button>
            </div>
            <Show when={invitationExpired()}>
                <p role="status">
                    This invitation expired. Copy a new one to connect an application.
                </p>
            </Show>
            <Show when={message()}>
                {result => (
                    <Show when={!invitationExpired() || result().failed}>
                        <p role={result().failed ? 'alert' : 'status'}>{result().text}</p>
                    </Show>
                )}
            </Show>
            <Show
                when={catalog()}
                fallback={
                    <Show
                        when={catalog.loading}
                        fallback={
                            <p role="alert">Could not load requests and connected applications.</p>
                        }
                    >
                        <p role="status">Loading connection requests…</p>
                    </Show>
                }
            >
                {current => (
                    <>
                        <div class="import-pairing-list">
                            <h4>Pending requests</h4>
                            <Show when={invitationExpiry() !== undefined}>
                                <p role="status">
                                    {current().pending.length
                                        ? 'A connection request is ready to review.'
                                        : 'Waiting for a connection request…'}
                                </p>
                            </Show>
                            <For
                                each={current().pending.map(
                                    request => `${current().catalogId}:${request.id}`
                                )}
                                fallback={<p>No requests are waiting for approval.</p>}
                            >
                                {requestKey => {
                                    const request = () =>
                                        current().pending.find(
                                            item =>
                                                `${current().catalogId}:${item.id}` === requestKey
                                        );
                                    return (
                                        <Show when={request()}>
                                            {pending => (
                                                <ImportConsentRequest
                                                    request={pending()}
                                                    catalog={current()}
                                                    disabled={disabled()}
                                                    approve={approval =>
                                                        void perform(
                                                            async () => {
                                                                await properties.pairing.approve(
                                                                    approval
                                                                );
                                                                setAwaitingClaims(current => [
                                                                    ...current,
                                                                    {
                                                                        id: approval.requestId,
                                                                        until:
                                                                            Date.now() +
                                                                            MAX_CLAIM_WAIT_MS
                                                                    }
                                                                ]);
                                                                setInvitationExpiry(undefined);
                                                                setInvitationExpired(false);
                                                            },
                                                            'Request approved.',
                                                            'Could not approve this request. It may have expired.'
                                                        )
                                                    }
                                                    reject={requestId =>
                                                        void perform(
                                                            () =>
                                                                properties.pairing.reject(
                                                                    requestId
                                                                ),
                                                            'Request declined.',
                                                            'Could not decline this request.'
                                                        )
                                                    }
                                                />
                                            )}
                                        </Show>
                                    );
                                }}
                            </For>
                        </div>
                        <div class="import-pairing-list">
                            <h4>Connected applications</h4>
                            <Show when={awaitingClaims().length}>
                                <p role="status">
                                    Waiting for approved applications to finish connecting…
                                </p>
                            </Show>
                            <For
                                each={current().clients}
                                fallback={<p>No connected applications.</p>}
                            >
                                {client => (
                                    <div class="import-pairing-entry">
                                        <span>{client.clientName}</span>
                                        <p>
                                            {client.scopes
                                                .map(scope => importScopeLabels[scope])
                                                .join(' · ')}
                                        </p>
                                        <Show when={client.rootIds.length}>
                                            <p>
                                                {client.rootIds
                                                    .map(
                                                        id =>
                                                            current().roots.find(
                                                                root => root.id === id
                                                            )?.name ?? 'Unavailable folder'
                                                    )
                                                    .join(' · ')}
                                            </p>
                                        </Show>
                                        <div class="import-pairing-buttons">
                                            <Button
                                                size="sm"
                                                variant="outline"
                                                disabled={disabled()}
                                                onClick={() =>
                                                    void perform(
                                                        () =>
                                                            properties.pairing.revoke(
                                                                current().catalogId,
                                                                client.id
                                                            ),
                                                        'Application access revoked.',
                                                        'Could not revoke application access.'
                                                    )
                                                }
                                            >
                                                Revoke access
                                            </Button>
                                        </div>
                                    </div>
                                )}
                            </For>
                        </div>
                    </>
                )}
            </Show>
        </div>
    );
};
