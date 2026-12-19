import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

test('release builds and both report paths are free of shared credentials', () => {
    for (const file of ['src-tauri/build.rs', '.github/workflows/release.yml', 'src-tauri/src/lyrics.rs']) {
        const source = readFileSync(new URL('../' + file, import.meta.url), 'utf8');
        assert.doesNotMatch(source, /AUDOS_SECRET|X-Audos-Secret|fallback-secret/i);
        if (file.endsWith('lyrics.rs')) {
            assert.equal(source.match(/post_report\(&serde_json::json!/g)?.length, 2);
            assert.match(source, /redirect::Policy::none\(\)/);
        }
    }
});
