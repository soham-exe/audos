export interface ProxySession {
    port: number;
    token: string;
}

// HTML media elements cannot attach an Authorization header.
export function streamUrl(session: ProxySession | null, id: string): string {
    if (!session) throw new Error('Proxy is not ready');
    const query = new URLSearchParams({ yt_id: id, token: session.token });
    return 'http://127.0.0.1:' + session.port + '/stream?' + query;
}
