import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const read = file => readFileSync(new URL('../src-tauri/src/' + file + '.rs', import.meta.url), 'utf8');

test('no setup execution or unverified fallback', () => {
    const setup = read('yt_setup');
    assert.doesNotMatch(setup, /Command::|releases\/latest|nightly-builds/);
    assert.match(setup, /verify\(&staged, expected\)\?;\s*staged\.persist/);
    const bridge = read('yt_bridge');
    assert.match(bridge, /verified_file\(path\)[\s\S]*Command::new\(path\)/);
    assert.doesNotMatch(bridge, /unwrap_or_else\(\|\| "yt-dlp"/);
    for (const file of ['download', 'radio', 'home_feed']) {
        assert.doesNotMatch(read(file), /Command::new/);
        assert.match(read(file), /verified_command\(\)\.await\?/);
    }
});
