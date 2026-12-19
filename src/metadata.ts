export function escapeHtml(value: unknown): string {
    return metadataText(value)
        .replace(/&/g, '&amp;')
        .replace(/</g, '&lt;')
        .replace(/>/g, '&gt;')
        .replace(/"/g, '&quot;')
        .replace(/'/g, '&#39;');
}

export function metadataText(value: unknown): string {
    return typeof value === 'string' ? value : '';
}

export function artworkUrl(value: unknown): string {
    if (typeof value !== 'string' || /[\x00-\x20\x7f\\]/.test(value)) return '';
    if (/^data:image\/(?:jpeg|jpg|png|gif|webp|bmp|avif);base64,[A-Za-z0-9+/]+={0,2}$/i.test(value)) {
        return value;
    }
    try {
        const url = new URL(value);
        return url.protocol === 'https:' && url.host === 'i.ytimg.com' && !url.username && !url.password
            ? url.href : '';
    } catch {
        return '';
    }
}

export function coverStyle(value: unknown): string {
    const url = artworkUrl(value);
    return url ? 'url("' + url + '")' : 'none';
}
