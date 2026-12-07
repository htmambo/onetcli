import type Database from 'better-sqlite3';
import type { SyncDataRecord } from '../types/models.js';
export const SYNC_PAGE_BYTES = 4 * 1024 * 1024;
// Includes escaped JSON and metadata, including legacy records predating limits.
// Reserve envelope/camelCase overhead conservatively per item.
export function syncItemBytes(item: SyncDataRecord): number {
    return Buffer.byteLength(JSON.stringify(item)) + 256;
}
export class SyncLimitError extends Error {
    readonly statusCode = 413;
}
export class SyncPageChangedError extends Error {
    readonly statusCode = 409;
}
function positive(name: string, fallback: number): number {
    const value = Number(process.env[name] ?? fallback);
    if (!Number.isSafeInteger(value) || value < 1)
        throw new Error(`Invalid ${name}`);
    return value;
}
export function enforceSyncQuota(db: Database.Database, owner: string, data: string, previous?: string) {
    const size = Buffer.byteLength(data);
    const oldSize = previous === undefined ? 0 : Buffer.byteLength(previous);
    const itemMax = positive('SYNC_SERVER_MAX_ITEM_BYTES', 512 * 1024);
    const userMax = positive('SYNC_SERVER_MAX_USER_BYTES', 100 * 1024 * 1024);
    const countMax = positive('SYNC_SERVER_MAX_USER_ITEMS', 10000);
    const usage = (db.prepare('SELECT item_count AS count, payload_bytes AS bytes FROM sync_revisions WHERE owner_id=?').get(owner) as {
        count: number;
        bytes: number;
    } | undefined) ?? { count: 0, bytes: 0 };
    // 已超额的用户仍可缩减现有项；删除标记不释放仍需同步的密文空间。
    if (previous !== undefined && size <= oldSize)
        return;
    if (size > itemMax || usage.bytes - oldSize + size > userMax || (previous === undefined && usage.count >= countMax))
        throw new SyncLimitError('同步存储配额已满，请缩减数据或联系管理员');
}
export function decodeSyncCursor(cursor: string): [
    string,
    string,
    number
] {
    try {
        if (cursor.length > 1024)
            throw new Error();
        const value: unknown = JSON.parse(Buffer.from(cursor, 'base64url').toString('utf8'));
        if (!Array.isArray(value) || value.length !== 3 || typeof value[0] !== 'string' || typeof value[1] !== 'string' || !/^\d{4}-\d\d-\d\dT/.test(value[0]) || new Date(value[0]).toISOString() !== value[0] || !value[1] || value[1].length > 128 || !Number.isSafeInteger(value[2]) || value[2] < 0)
            throw new Error();
        return value as [
            string,
            string,
            number
        ];
    }
    catch {
        throw new Error('无效的同步游标');
    }
}
