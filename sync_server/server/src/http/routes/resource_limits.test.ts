import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import Fastify from 'fastify';
import { env } from '../../config/env.js';
import { DatabaseClient } from '../../db/database.js';
import { AuthService } from '../../services/auth.js';
import { authPlugin } from '../plugins/auth.js';
import { registerSyncRoutes } from './sync.js';
test('数据库异常返回泛化500，输入错误保持400且不暴露内部信息', async (t) => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'sync-errors-'));
    const db = new DatabaseClient(path.join(dir, 'test.db'), env.migrationsPath);
    const app = Fastify({ logger: false });
    const auth = new AuthService(db, 1);
    app.decorate('database', db);
    app.decorate('authService', auth);
    app.register(authPlugin);
    await registerSyncRoutes(app);
    try {
        const user = await auth.register('errors@example.invalid', 'test-password-123');
        const headers = { authorization: `Bearer ${user.token}` };
        const payload = { dataType: 'test', encryptedData: 'cipher', keyVersion: 3, version: 1 };
        const cases = [
            ['GET', '/items?limit=1', 'listSyncPage'],
            ['POST', '/items', 'createSyncItem'],
            ['PUT', '/items/id', 'updateSyncItem'],
            ['GET', '/items/id', 'getSyncItem'],
            ['DELETE', '/items/id', 'softDeleteSyncItem'],
            ['DELETE', '/items', 'clearSyncData'],
            ['GET', '/config', 'getUserConfig'],
            ['PUT', '/config', 'upsertUserConfig'],
        ] as const;
        for (const [method, suffix, operation] of cases) {
            const failure = t.mock.method(db, operation, () => { throw new Error('SELECT secret FROM /private/database'); });
            try {
                const response = await app.inject({ method, url: '/api/v1/sync' + suffix, headers,
                    ...(method === 'POST' || method === 'PUT' ? { payload: { ...payload, keyVerification: 'verifier' } } : {}) });
                assert.equal(response.statusCode, 500, operation);
                assert.equal(response.json().error.message, '同步服务暂时不可用', operation);
                assert.doesNotMatch(response.body, /SELECT|secret|private|database/);
            } finally { failure.mock.restore(); }
        }
        for (const query of ['cursor=invalid', 'since=invalid', 'since=999999999999999999']) {
            assert.equal((await app.inject({ url: '/api/v1/sync/items?' + query, headers })).statusCode, 400);
        }
        const raw = new (await import('better-sqlite3')).default(path.join(dir, 'test.db'));
        try { raw.exec('DROP TABLE sync_data'); } finally { raw.close(); }
        const response = await app.inject({ url: '/api/v1/sync/items?limit=1', headers });
        assert.equal(response.statusCode, 500);
        assert.doesNotMatch(response.body, /sync_data|SQLITE|no such table/);
    } finally {
        await app.close(); db.close(); fs.rmSync(dir, { recursive: true, force: true });
    }
});
test('分页稳定且显式限制返回条数，拒绝非法游标和超大密文', async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'sync-limits-'));
    const db = new DatabaseClient(path.join(dir, 'test.db'), env.migrationsPath);
    const app = Fastify({ logger: false });
    const auth = new AuthService(db, 1);
    app.decorate('database', db);
    app.decorate('authService', auth);
    app.register(authPlugin);
    await registerSyncRoutes(app);
    try {
        const user = await auth.register('limits@example.invalid', 'test-password-123');
        const headers = { authorization: `Bearer ${user.token}` };
        for (let i = 0; i < 5; i++)
            db.createSyncItem({ ownerId: user.user.id, dataType: 'test', name: String(i), encryptedData: 'cipher', keyVersion: 3, checksum: '' });
        const first = await app.inject({ url: '/api/v1/sync/items?limit=2', headers });
        assert.equal(first.statusCode, 200);
        assert.equal(first.json().data.length, 2);
        const ids = new Set<string>();
        let cursor: string | null = null;
        do {
            const response: Awaited<ReturnType<typeof app.inject>> = await app.inject({ url: '/api/v1/sync/items?limit=2' + (cursor ? '&cursor=' + encodeURIComponent(cursor) : ''), headers });
            assert.equal(response.statusCode, 200);
            for (const item of response.json().data) {
                assert.ok(!ids.has(item.id));
                ids.add(item.id);
            }
            cursor = response.json().nextCursor;
        } while (cursor);
        assert.equal(ids.size, 5);
        assert.equal((await app.inject({ url: '/api/v1/sync/items?limit=2&cursor=invalid', headers })).statusCode, 400);
        assert.equal((await app.inject({ method: 'POST', url: '/api/v1/sync/items', headers, payload: { dataType: 'test', encryptedData: 'x'.repeat(512 * 1024 + 1), keyVersion: 3 } })).statusCode, 413);
    }
    finally {
        await app.close();
        db.close();
        fs.rmSync(dir, { recursive: true, force: true });
    }
});
test('配额拒绝增长但允许缩减，冲突更新不改变数据', () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'sync-quota-'));
    const db = new DatabaseClient(path.join(dir, 'test.db'), env.migrationsPath);
    const key = 'SYNC_SERVER_MAX_USER_BYTES';
    const old = process.env[key];
    process.env[key] = '10';
    try {
        const user = db.createUser('quota@example.invalid', 'test-hash');
        const input = { ownerId: user.id, dataType: 'test', name: '', encryptedData: '12345678', keyVersion: 3, checksum: '' };
        const item = db.createSyncItem(input);
        assert.throws(() => db.createSyncItem({ ...input, encryptedData: '123' }), /配额/);
        assert.equal(db.updateSyncItem({ ...input, id: item.id, version: 99, encryptedData: '12345678901' }), null);
        assert.throws(() => db.updateSyncItem({ ...input, id: item.id, version: 1, encryptedData: '12345678901' }), /配额/);
        assert.equal(db.updateSyncItem({ ...input, id: item.id, version: 1, encryptedData: '1' })?.encrypted_data, '1');
        assert.ok(db.createSyncItem({ ...input, encryptedData: '123456789' }));
    }
    finally {
        if (old === undefined)
            delete process.env[key];
        else
            process.env[key] = old;
        db.close();
        fs.rmSync(dir, { recursive: true, force: true });
    }
});
test('分页过程中数据变化必须显式冲突，不能静默跳过记录', () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'sync-revision-'));
    const db = new DatabaseClient(path.join(dir, 'test.db'), env.migrationsPath);
    try {
        const user = db.createUser('revision@example.invalid', 'hash');
        const input = { ownerId: user.id, dataType: 'test', name: '', encryptedData: 'data', keyVersion: 3, checksum: '' };
        const item = db.createSyncItem(input);
        const page = db.listSyncPage({ ownerId: user.id, limit: 1 });
        const cursor = Buffer.from(JSON.stringify([item.updated_at, item.id, page.revision])).toString('base64url');
        db.updateSyncItem({ ...input, id: item.id, version: 1, encryptedData: 'new' });
        assert.throws(() => db.listSyncPage({ ownerId: user.id, limit: 1, cursor }), /分页期间数据已变化/);
    }
    finally {
        db.close();
        fs.rmSync(dir, { recursive: true, force: true });
    }
});
test('同时间戳稳定分页包含删除项，旧客户端不得静默截断', async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'sync-pages-'));
    const db = new DatabaseClient(path.join(dir, 'test.db'), env.migrationsPath);
    const app = Fastify({ logger: false });
    const auth = new AuthService(db, 1);
    app.decorate('database', db);
    app.decorate('authService', auth);
    app.register(authPlugin);
    await registerSyncRoutes(app);
    try {
        const user = await auth.register('pages@example.invalid', 'test-password-123');
        const headers = { authorization: `Bearer ${user.token}` };
        for (let i = 0; i < 501; i++)
            db.createSyncItem({ ownerId: user.user.id, dataType: 'test', name: '', encryptedData: 'data', keyVersion: 3, checksum: '' });
        const first = db.listSyncPage({ ownerId: user.user.id, limit: 1 }).items[0]!;
        db.softDeleteSyncItem(user.user.id, first.id);
        const raw = new (await import('better-sqlite3')).default(path.join(dir, 'test.db'));
        raw.prepare('UPDATE sync_data SET updated_at=?').run('2026-01-01T00:00:00.000Z');
        raw.close();
        assert.equal((await app.inject({ url: '/api/v1/sync/items', headers })).statusCode, 413);
        for (const limit of ['0', '501', 'NaN', '2.5'])
            assert.equal((await app.inject({ url: '/api/v1/sync/items?limit=' + limit, headers })).statusCode, 400);
        let cursor: string | null = null;
        const ids = new Set<string>();
        let deleted = 0;
        do {
            const res: Awaited<ReturnType<typeof app.inject>> = await app.inject({ url: '/api/v1/sync/items?limit=100' + (cursor ? '&cursor=' + cursor : ''), headers });
            assert.equal(res.statusCode, 200);
            for (const item of res.json().data) {
                assert.ok(!ids.has(item.id));
                ids.add(item.id);
                if (item.deletedAt)
                    deleted++;
            }
            cursor = res.json().nextCursor;
        } while (cursor);
        assert.equal(ids.size, 501);
        assert.equal(deleted, 1);
    }
    finally {
        await app.close();
        db.close();
        fs.rmSync(dir, { recursive: true, force: true });
    }
});
test('metadata不能绕过密文配额，计数触发器随更新清空保持一致', async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'sync-metadata-'));
    const db = new DatabaseClient(path.join(dir, 'test.db'), env.migrationsPath);
    const app = Fastify({ logger: false });
    const auth = new AuthService(db, 1);
    app.decorate('database', db);
    app.decorate('authService', auth);
    app.register(authPlugin);
    await registerSyncRoutes(app);
    try {
        const user = await auth.register('metadata@example.invalid', 'test-password-123');
        const headers = { authorization: `Bearer ${user.token}` };
        const payload = { dataType: 'test', encryptedData: 'x', keyVersion: 3, checksum: 'a'.repeat(257) };
        assert.equal((await app.inject({ method: 'POST', url: '/api/v1/sync/items', headers, payload })).statusCode, 400);
        const item = db.createSyncItem({ ownerId: user.user.id, dataType: 'test', name: '', encryptedData: '你好', keyVersion: 3, checksum: '' });
        db.updateSyncItem({ ownerId: user.user.id, id: item.id, name: '', encryptedData: 'a', keyVersion: 3, checksum: '', version: 1 });
        const raw = new (await import('better-sqlite3')).default(path.join(dir, 'test.db'));
        assert.deepEqual(raw.prepare('SELECT item_count,payload_bytes FROM sync_revisions WHERE owner_id=?').get(user.user.id), { item_count: 1, payload_bytes: 1 });
        for (let i = 0; i < 6; i++)
            db.createSyncItem({ ownerId: user.user.id, dataType: 'test', name: '', encryptedData: 'a', keyVersion: 3, checksum: '' });
        raw.prepare('UPDATE sync_data SET checksum=? WHERE owner_id=?').run('x'.repeat(800 * 1024), user.user.id);
        const page = await app.inject({ url: '/api/v1/sync/items?limit=100', headers });
        assert.equal(page.statusCode, 200);
        assert.ok(Buffer.byteLength(page.body) < 4 * 1024 * 1024);
        assert.ok(page.json().nextCursor);
        raw.prepare('UPDATE sync_data SET checksum=? WHERE owner_id=?').run('x'.repeat(4 * 1024 * 1024), user.user.id);
        assert.equal((await app.inject({ url: '/api/v1/sync/items?limit=100', headers })).statusCode, 413);
        raw.prepare('DELETE FROM sync_data WHERE owner_id=?').run(user.user.id);
        assert.deepEqual(raw.prepare('SELECT item_count,payload_bytes FROM sync_revisions WHERE owner_id=?').get(user.user.id), { item_count: 0, payload_bytes: 0 });
        raw.close();
    }
    finally {
        await app.close();
        db.close();
        fs.rmSync(dir, { recursive: true, force: true });
    }
});
