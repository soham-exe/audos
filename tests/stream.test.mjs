import test from 'node:test';
import assert from 'node:assert/strict';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { streamUrl } from '../src/stream.ts';

test('media and Range requests include the session and preserve parameter boundaries', async t => {
    const server = createServer((req, res) => {
        const query = new URL(req.url, 'http://127.0.0.1').searchParams;
        if (query.get('token') !== 'synthetic') return res.writeHead(403).end();
        if (query.get('yt_id') !== '01234567890') return res.writeHead(400).end();
        res.writeHead(req.headers.range ? 206 : 200).end('sample');
    });
    server.listen(0, '127.0.0.1');
    await once(server, 'listening');
    t.after(() => server.close());
    const session = { port: server.address().port, token: 'synthetic' };
    const url = streamUrl(session, '01234567890');
    assert.equal((await fetch(url)).status, 200);
    assert.equal((await fetch(url, { headers: { Range: 'bytes=0-0' } })).status, 206);
    const malformed = streamUrl(session, '01234567890&token=other');
    assert.equal((await fetch(malformed)).status, 400);
    assert.throws(() => streamUrl(null, '01234567890'));
});
