import { defineConfig } from 'vitest/config';
import solid from 'vite-plugin-solid';

export default defineConfig({
    plugins: [solid({ hot: false })],
    test: {
        environment: 'jsdom',
        // Let jsdom provide localStorage when Node exposes its experimental Web Storage.
        execArgv: process.allowedNodeEnvironmentFlags.has('--no-experimental-webstorage')
            ? ['--no-experimental-webstorage']
            : [],
        globals: true,
        include: ['src/**/*.{test,spec}.{js,ts,jsx,tsx}']
    }
});
