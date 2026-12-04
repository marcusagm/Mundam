import { invoke } from '@tauri-apps/api/core';
import type { ExternalImportClient, ExternalImportEndpoint } from '../../lib/externalImport';
import { writeText } from '@tauri-apps/plugin-clipboard-manager';

/** Desktop adapter for local import API controls. */
export const desktopExternalImport: ExternalImportClient = {
    status: () => invoke('get_external_import_status'),
    start: () => invoke('start_external_import'),
    stop: () => invoke('stop_external_import'),
    pairing: {
        copyInvitation: async () => {
            const invitation = await invoke<
                ExternalImportEndpoint & {
                    version: number;
                    code: string;
                    expiresAt: number;
                }
            >('create_external_import_invitation');
            await writeText(JSON.stringify(invitation));
            return invitation.expiresAt;
        },
        status: () => invoke('list_external_import_pairings'),
        approve: approval =>
            invoke('approve_external_import_pairing', {
                requestId: approval.requestId,
                catalogId: approval.catalogId,
                scopes: approval.scopes,
                rootIds: approval.rootIds
            }),
        reject: requestId => invoke('reject_external_import_pairing', { requestId }),
        revoke: (catalogId, clientId) =>
            invoke('revoke_external_import_client', { catalogId, clientId })
    }
};
