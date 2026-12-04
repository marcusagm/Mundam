import assert from 'node:assert/strict';
import { readFile, writeFile } from 'node:fs/promises';
import { test } from 'node:test';
import { componentNew, componentWit } from '@bytecodealliance/jco-transpile/wasm-tools';

test('the WebP histogram component fits the module budget and only imports the preview capability', async () => {
    const core = new URL(
        './target/histogram-reference/wasm32-unknown-unknown/release/mundam_wit_preview_check.wasm',
        import.meta.url
    );
    const component = await componentNew(await readFile(core), []);
    assert.ok(component.byteLength <= 256 * 1024, 'component exceeds the runtime module limit');
    const contract = await componentWit(component);
    assert.deepEqual(
        [...contract.matchAll(/^\s*import ([^;]+);$/gm)].map(match => match[1]),
        ['mundam:worker/image-preview@0.1.0']
    );
    assert.match(contract, /export calculate: func\(\) -> result<rgb-histogram, preview-error>/);
    await writeFile(new URL('./image-histogram-reference.component.wasm', core), component);
});
