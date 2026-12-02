import assert from 'node:assert/strict';
import { readFile, writeFile } from 'node:fs/promises';
import { test } from 'node:test';
import { componentNew, componentWit } from '@bytecodealliance/jco-transpile/wasm-tools';

test('componentizes the deterministic histogram fixture against the SDK world', async () => {
    const core = new URL(
        './target/histogram-fixture/wasm32-unknown-unknown/release/mundam_wit_preview_check.wasm',
        import.meta.url
    );
    const component = await componentNew(await readFile(core), []);
    const contract = await componentWit(component);
    assert.deepEqual(contract.match(/^\s+import [^;]+;/gm)?.map(line => line.trim()), [
        'import mundam:worker/image-preview@0.1.0;'
    ]);
    assert.match(contract, /export calculate: func\(\) -> result<rgb-histogram, preview-error>/);
    await writeFile(new URL('./image-histogram.component.wasm', core), component);
});
