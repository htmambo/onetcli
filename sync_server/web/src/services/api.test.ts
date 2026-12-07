import { afterEach, expect, it, vi } from 'vitest';
import { api } from './api';
afterEach(() => vi.unstubAllGlobals());
it('collects pages and preserves filters', async () => {
    const fetcher = vi.fn().mockResolvedValueOnce(new Response(JSON.stringify({ data: [{ id: 'a' }], nextCursor: 'cursor/+=' }))).mockResolvedValueOnce(new Response(JSON.stringify({ data: [{ id: 'b' }], nextCursor: null })));
    vi.stubGlobal('fetch', fetcher);
    expect((await api.listSyncItems('secret', { includeDeleted: false })).map(i => i.id)).toEqual(['a', 'b']);
    expect(fetcher.mock.calls[1]![0]).toContain('cursor=cursor%2F%2B%3D');
    expect(fetcher.mock.calls[1]![0]).toContain('includeDeleted=false');
});
it('rejects repeated cursor rather than looping', async () => {
    vi.stubGlobal('fetch', vi.fn().mockImplementation(() => Promise.resolve(new Response(JSON.stringify({ data: [], nextCursor: 'same' })))));
    await expect(api.listSyncItems('secret')).rejects.toThrow('同步分页未前进');
});
it('restarts a changed snapshot without retaining a partial list', async () => {
    const fetcher = vi.fn()
        .mockResolvedValueOnce(new Response(JSON.stringify({ data: [{ id: 'obsolete' }], nextCursor: 'first' })))
        .mockResolvedValueOnce(new Response(JSON.stringify({ error: { message: 'changed' } }), { status: 409 }))
        .mockResolvedValueOnce(new Response(JSON.stringify({ data: [{ id: 'fresh' }], nextCursor: null })));
    vi.stubGlobal('fetch', fetcher);
    expect((await api.listSyncItems('secret')).map(i => i.id)).toEqual(['fresh']);
    expect(fetcher.mock.calls[2]![0]).not.toContain('cursor=');
});
