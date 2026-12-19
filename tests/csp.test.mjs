import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const config = JSON.parse(readFileSync(new URL('../src-tauri/tauri.conf.json', import.meta.url)));
const { csp, dangerouslyDisableAssetCspModification } = config.app.security;

test('production denies unspecified resources and only runs packaged scripts', () => {
    for (const key of ['default-src', 'object-src', 'form-action', 'base-uri']) {
        assert.equal(csp[key], "'none'");
    }
    assert.equal(csp['script-src'], "'self'");
    assert.equal(csp['style-src-attr'], "'unsafe-inline'"); // Dynamic layout and skeletons
    assert.ok(!dangerouslyDisableAssetCspModification);
    assert.deepEqual(Object.keys(csp).sort(), [
        'base-uri', 'connect-src', 'default-src', 'font-src', 'form-action', 'img-src',
        'media-src', 'object-src', 'script-src', 'style-src', 'style-src-attr'
    ]);
});

test('keep IPC, the connectivity probe, proxy, artwork and fonts narrowly scoped', () => {
    assert.equal(csp['connect-src'], "'self' ipc: http://ipc.localhost http://127.0.0.1:* https://www.gstatic.com/generate_204");
    assert.equal(csp['media-src'], "'self' asset: http://asset.localhost http://127.0.0.1:*");
    assert.equal(csp['img-src'], "'self' data: asset: http://asset.localhost https://i.ytimg.com");
    assert.equal(csp['style-src'], "'self' https://fonts.googleapis.com");
    assert.equal(csp['font-src'], "'self' https://fonts.gstatic.com");
    assert.equal(config.bundle.createUpdaterArtifacts, true);
    assert.ok(config.plugins.updater.pubkey);
});
