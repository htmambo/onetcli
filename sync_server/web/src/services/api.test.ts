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

it('requests a single metadata page and exposes revision conflicts to the view', async () => {
    const fetcher = vi.fn()
        .mockResolvedValueOnce(new Response(JSON.stringify({ data: [{ id: 'first' }], nextCursor: 'cursor/+=' })))
        .mockResolvedValueOnce(new Response(JSON.stringify({ error: { message: 'changed' } }), { status: 409 }));
    vi.stubGlobal('fetch', fetcher);

    const filters = { limit: 20, status: 'deleted', dataType: 'credential' } as const;
    const page = await api.listSyncMetadata('fixture-token', filters);
    expect(page).toEqual({ data: [{ id: 'first' }], nextCursor: 'cursor/+=' });
    expect(fetcher).toHaveBeenCalledTimes(1);
    await expect(api.listSyncMetadata('fixture-token', { ...filters, cursor: page.nextCursor! })).rejects.toMatchObject({ status: 409 });
    expect(fetcher).toHaveBeenCalledTimes(2);
    const request = new URL(fetcher.mock.calls[1]![0], 'https://example.invalid');
    expect(request.pathname).toBe('/api/v1/sync/metadata');
    expect([...request.searchParams]).toEqual([
        ['limit', '20'], ['status', 'deleted'], ['dataType', 'credential'], ['cursor', 'cursor/+='],
    ]);
});

it('rejects invalid successful metadata and summary responses', async () => {
    const fetcher = vi.fn()
        .mockResolvedValueOnce(new Response('<html>upstream maintenance</html>'))
        .mockResolvedValueOnce(new Response(JSON.stringify({ data: [], nextCursor: 123 })))
        .mockResolvedValueOnce(new Response(JSON.stringify({ data: {} })));
    vi.stubGlobal('fetch', fetcher);

    const filters = { limit: 20, status: 'active' } as const;
    await expect(api.listSyncMetadata('fixture-token', filters)).rejects.toMatchObject({ status: 502 });
    await expect(api.listSyncMetadata('fixture-token', filters)).rejects.toMatchObject({ status: 502 });
    await expect(api.getSyncSummary('fixture-token')).rejects.toMatchObject({ status: 502 });
});
