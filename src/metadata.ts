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

// The scanner emits embedded covers and YouTube supplies HTTPS thumbnails.
export function artworkUrl(value: unknown): string {
    if (typeof value !== 'string' || /[\x00-\x20\x7f\\]/.test(value)) return '';
    if (/^data:image\/(?:jpeg|jpg|png|gif|webp|bmp|avif);base64,[A-Za-z0-9+/]+={0,2}$/i.test(value)) {
        return value;
    }
    try {
        const url = new URL(value);
        if (url.protocol === 'https:' && url.host === 'i.ytimg.com' && !url.username && !url.password) {
            return url.href;
        }
    } catch {
        // Missing or malformed artwork falls back to the placeholder.
    }
    return '';
}

export function coverStyle(value: unknown): string {
    const url = artworkUrl(value);
    return url ? 'url("' + url + '")' : 'none';
}
