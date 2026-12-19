import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { artworkUrl, coverStyle, escapeHtml, metadataText } from '../src/metadata.ts';

test('titles, filenames and lyric lines stay literal', () => {
    const text = "A & B <demo> \"' 🎵";
    assert.equal(metadataText(text), text);
    assert.equal(escapeHtml(text), 'A &amp; B &lt;demo&gt; &quot;&#39; 🎵');
    for (const value of [null, undefined, {}, 9, ['name']]) {
        assert.equal(escapeHtml(value), '');
        assert.equal(artworkUrl(value), '');
    }
});

test('artwork accepts only embedded raster images and YouTube thumbnails', () => {
    for (const url of ['https://i.ytimg.com/vi/example/hqdefault.jpg', 'data:image/png;base64,YQ==']) {
        assert.equal(artworkUrl(url), url);
        assert.equal(coverStyle(url), 'url("' + url + '")');
    }
    for (const url of ['http://i.ytimg.com/x', 'https://i.ytimg.com.invalid/x',
        'https://user@i.ytimg.com/x', 'data:image/svg+xml;base64,YQ==', 'data:image/png;base64,<>',
        'blob:https://i.ytimg.com/example', 'file:///demo', 'invalid', 'javascript:void(0)']) {
        assert.equal(coverStyle(url), 'none');
    }
    assert.equal(coverStyle('https://i.ytimg.com/a"b'), 'url("https://i.ytimg.com/a%22b")');
});

test('dynamic HTML templates do not interpolate raw metadata', () => {
    const source = readFileSync(new URL('../src/main.ts', import.meta.url), 'utf8');
    for (const [html] of source.matchAll(/\.innerHTML\s*=\s*\x60[^\x60]*\x60/g)) {
        assert.doesNotMatch(html, /\$\{(?:track\.|currentTrack\.|pl\.|t\.|artist\}|album\}|version\}|contextName|thumbUrl|e\})/);
    }
    assert.match(source, /escapeHtml\(line\.text\)/);
});
