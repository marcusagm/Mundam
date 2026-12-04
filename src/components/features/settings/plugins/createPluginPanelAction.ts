import { createSignal } from 'solid-js';

/** Serializes user actions and clears feedback from the previous action. */
export function createPluginPanelAction() {
    const [busy, setBusy] = createSignal(false);
    const [status, setStatus] = createSignal('');
    const [failure, setFailure] = createSignal('');
    const [packageFailure, setPackageFailure] = createSignal('');
    const [activationFailure, setActivationFailure] = createSignal('');

    const runAction = async (
        action: () => Promise<void>,
        failureMessage: string,
        showFailure: (message: string) => void = setFailure
    ) => {
        if (busy()) return false;
        setBusy(true);
        setFailure('');
        setPackageFailure('');
        setActivationFailure('');
        setStatus('');
        try {
            await action();
            return true;
        } catch {
            showFailure(failureMessage);
            return false;
        } finally {
            setBusy(false);
        }
    };

    return {
        busy,
        status,
        setStatus,
        failure,
        packageFailure,
        setPackageFailure,
        activationFailure,
        setActivationFailure,
        runAction
    };
}
