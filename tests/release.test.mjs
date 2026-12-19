import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const read = path => readFileSync(new URL('../' + path, import.meta.url), 'utf8');
const workflow = read('.github/workflows/release.yml');
const [build, release] = workflow.split('\n  release:');

test('actions use immutable revisions and only a tagged release can sign', () => {
    const refs = [...workflow.matchAll(/uses:\s*(\S+)/g)];
    assert.ok(refs.length);
    for (const [, ref] of refs) assert.match(ref, /^[\w-]+\/[\w-]+@[a-f0-9]{40}$/);
    for (const job of [build, release]) {
        assert.match(job, /if: startsWith\(github.ref, 'refs\/tags\/v'\)/);
        assert.match(job, /persist-credentials: false/);
        assert.match(job, /npm ci --ignore-scripts/);
    }
    assert.doesNotMatch(build, /secrets\.|contents: write/);
    assert.match(build, /--no-sign -- --locked/);
    assert.match(release, /environment: release/);
    const signingSteps = release.split('\n      - ').filter(step => step.includes('TAURI_SIGNING'));
    assert.equal(signingSteps.length, 1);
    assert.match(signingSteps[0], /signer sign/);
});

test('preserve the signed Windows updater and draft-only publication', () => {
    const config = JSON.parse(read('src-tauri/tauri.conf.json'));
    assert.equal(config.bundle.createUpdaterArtifacts, true);
    assert.deepEqual(config.bundle.targets, ['nsis']);
    assert.match(release, /digest-mismatch: error/);
    assert.match(release, /'windows-x86_64' = @\{ signature = \$signature; url = \$url \}/);
    assert.match(release, /gh release create .*--verify-tag --draft .*\.sig" latest\.json/);
});
