import { enforceSyncQuota, decodeSyncCursor, SyncPageChangedError, SyncLimitError, syncItemBytes, SYNC_PAGE_BYTES } from "./sync_limits.js";
import fs from "node:fs";
import path from "node:path";
import Database from "better-sqlite3";
import type { AdminUserSummary, PublicUser, SessionRecord, SyncDataRecord, SyncMetadataRecord, SyncTypeSummary, UserConfigRecord, UserRecord } from "../types/models.js";
import { createId } from "../utils/id.js";
import { nowIso } from "../utils/time.js";
import { runMigrations } from "./migrations.js";

type UserRole = "admin" | "user";
type UserStatus = "active" | "disabled";

export interface CreateSyncItemInput {
  id?: string;
  ownerId: string;
  dataType: string;
  name: string;
  encryptedData: string;
  keyVersion: number;
  checksum: string;
}

export interface UpdateSyncItemInput {
  id: string;
  ownerId: string;
  name: string;
  encryptedData: string;
  keyVersion: number;
  checksum: string;
  version: number;
  deletedAt?: string | null;
}

export interface ListSyncItemsInput {
  ownerId: string;
  dataType?: string;
  since?: string;
  includeDeleted?: boolean;
  limit?: number;
  cursor?: string;
}

type SyncItemStatus = "active" | "deleted" | "all";
const SYNC_METADATA_COLUMNS = "id, data_type, name, key_version, version, updated_at, deleted_at";

function toPublicUser(user: UserRecord): PublicUser {
  return {
    id: user.id,
    email: user.email,
    nickname: user.nickname,
    role: user.role,
    status: user.status,
    createdAt: user.created_at,
    updatedAt: user.updated_at,
    lastLoginAt: user.last_login_at,
  };
}

export class DatabaseClient {
  private readonly db: Database.Database;

  constructor(dbPath: string, migrationsPath: string) {
    fs.mkdirSync(path.dirname(dbPath), { recursive: true });
    this.db = new Database(dbPath);
    this.db.pragma("journal_mode = WAL");
    this.db.pragma("foreign_keys = ON");
    this.db.pragma("busy_timeout = 5000");
    runMigrations(this.db, migrationsPath);
  }

  createUser(
    email: string,
    passwordHash: string,
    role: UserRole = "user",
    status: UserStatus = "active",
    nickname: string = email,
  ): UserRecord {
    const now = nowIso();
    const user: UserRecord = {
      id: createId(),
      email,
      nickname,
      password_hash: passwordHash,
      role,
      status,
      created_at: now,
      updated_at: now,
      last_login_at: null,
    };

    this.db
      .prepare(
        `
        INSERT INTO users (id, email, nickname, password_hash, role, status, created_at, updated_at, last_login_at)
        VALUES (@id, @email, @nickname, @password_hash, @role, @status, @created_at, @updated_at, @last_login_at)
      `,
      )
      .run(user);

    return user;
  }

  findUserByEmail(email: string): UserRecord | null {
    return (this.db.prepare("SELECT * FROM users WHERE email = ?").get(email) as UserRecord | undefined) ?? null;
  }

  findUserById(id: string): UserRecord | null {
    return (this.db.prepare("SELECT * FROM users WHERE id = ?").get(id) as UserRecord | undefined) ?? null;
  }

  resetUserPasswordAndRevokeSessions(userId: string, passwordHash: string): number | null {
    return this.db.transaction(() => {
      const result = this.db
        .prepare("UPDATE users SET password_hash = ?, updated_at = ? WHERE id = ?")
        .run(passwordHash, nowIso(), userId);
      if (result.changes !== 1) return null;

      return this.db.prepare("DELETE FROM auth_sessions WHERE user_id = ?").run(userId).changes;
    }).immediate();
  }

  updateUserPasswordAndRevokeOtherSessions(
    userId: string, verifiedPasswordHash: string, passwordHash: string, currentTokenHash: string,
  ): boolean {
    return this.db.transaction(() => {
      const now = nowIso();
      const result = this.db.prepare(
        "UPDATE users SET password_hash = ?, updated_at = ? " +
        "WHERE id = ? AND status = 'active' AND password_hash = ? AND EXISTS (" +
        "SELECT 1 FROM auth_sessions WHERE user_id = users.id AND token_hash = ? AND expires_at > ?)"
      ).run(passwordHash, now, userId, verifiedPasswordHash, currentTokenHash, now);
      if (result.changes !== 1) return false;

      this.db.prepare("DELETE FROM auth_sessions WHERE user_id = ? AND token_hash <> ?").run(userId, currentTokenHash);
      return true;
    }).immediate();
  }

  createSessionForVerifiedUser(
    userId: string, verifiedPasswordHash: string, tokenHash: string, expiresAt: string, recordLogin = false,
    refreshTokenHash?: string,
  ): PublicUser | null {
    return this.db.transaction(() => {
      const user = this.db.prepare("SELECT * FROM users WHERE id = ? AND status = 'active' AND password_hash = ?")
        .get(userId, verifiedPasswordHash) as UserRecord | undefined;
      if (!user) return null;

      this.insertSession(userId, tokenHash, expiresAt, refreshTokenHash ?? null);
      if (recordLogin) {
        const now = nowIso();
        this.db.prepare("UPDATE users SET last_login_at = ?, updated_at = ? WHERE id = ?").run(now, now, userId);
      }
      return toPublicUser(user);
    }).immediate();
  }

  rotateSession(currentRefreshTokenHash: string, tokenHash: string, expiresAt: string, newRefreshTokenHash?: string): PublicUser | null {
    return this.db.transaction(() => {
      // 兼容旧 session（refresh_token_hash 为 NULL）：先按 refresh_token_hash 查找，
      // 再按 token_hash 回退，确保已有 session 在迁移后仍可刷新一次。
      let current = this.findSessionWithUserByRefreshTokenHash(currentRefreshTokenHash)
        ?? this.findSessionWithUserByTokenHash(currentRefreshTokenHash);
      if (!current) return null;
      if (current.user.status !== "active" || current.session.expires_at <= nowIso()) {
        this.deleteSession(current.session.token_hash);
        return null;
      }

      this.deleteSession(current.session.token_hash);
      this.insertSession(current.user.id, tokenHash, expiresAt, newRefreshTokenHash ?? null);
      return toPublicUser(current.user);
    }).immediate();
  }

  private insertSession(userId: string, tokenHash: string, expiresAt: string, refreshTokenHash: string | null) {
    const now = nowIso();
    const session: SessionRecord = {
      id: createId(),
      user_id: userId,
      token_hash: tokenHash,
      refresh_token_hash: refreshTokenHash,
      expires_at: expiresAt,
      created_at: now,
      last_used_at: now,
    };

    this.db
      .prepare(
        `
        INSERT INTO auth_sessions (id, user_id, token_hash, refresh_token_hash, expires_at, created_at, last_used_at)
        VALUES (@id, @user_id, @token_hash, @refresh_token_hash, @expires_at, @created_at, @last_used_at)
      `,
      )
      .run(session);
  }

  findSessionWithUserByTokenHash(tokenHash: string): { session: SessionRecord; user: UserRecord } | null {
    const row =
      (this.db
        .prepare(
          `
          SELECT
            s.id as s_id,
            s.user_id as s_user_id,
            s.token_hash as s_token_hash,
            s.expires_at as s_expires_at,
            s.created_at as s_created_at,
            s.last_used_at as s_last_used_at,
            u.id as u_id,
            u.email as u_email,
            u.nickname as u_nickname,
            u.password_hash as u_password_hash,
            u.role as u_role,
            u.status as u_status,
            u.created_at as u_created_at,
            u.updated_at as u_updated_at,
            u.last_login_at as u_last_login_at
          FROM auth_sessions s
          JOIN users u ON u.id = s.user_id
          WHERE s.token_hash = ?
        `,
        )
        .get(tokenHash) as Record<string, string> | undefined) ?? null;

    if (!row) {
      return null;
    }

    return {
      session: {
        id: row.s_id,
        user_id: row.s_user_id,
        token_hash: row.s_token_hash,
        refresh_token_hash: row.s_refresh_token_hash ?? null,
        expires_at: row.s_expires_at,
        created_at: row.s_created_at,
        last_used_at: row.s_last_used_at,
      },
      user: {
        id: row.u_id,
        email: row.u_email,
        nickname: row.u_nickname,
        password_hash: row.u_password_hash,
        role: row.u_role as UserRole,
        status: row.u_status as UserStatus,
        created_at: row.u_created_at,
        updated_at: row.u_updated_at,
        last_login_at: row.u_last_login_at ?? null,
      },
    };
  }

  findSessionWithUserByRefreshTokenHash(refreshTokenHash: string): { session: SessionRecord; user: UserRecord } | null {
    const row =
      (this.db
        .prepare(
          `
          SELECT
            s.id as s_id,
            s.user_id as s_user_id,
            s.token_hash as s_token_hash,
            s.refresh_token_hash as s_refresh_token_hash,
            s.expires_at as s_expires_at,
            s.created_at as s_created_at,
            s.last_used_at as s_last_used_at,
            u.id as u_id,
            u.email as u_email,
            u.nickname as u_nickname,
            u.password_hash as u_password_hash,
            u.role as u_role,
            u.status as u_status,
            u.created_at as u_created_at,
            u.updated_at as u_updated_at,
            u.last_login_at as u_last_login_at
          FROM auth_sessions s
          JOIN users u ON u.id = s.user_id
          WHERE s.refresh_token_hash = ?
        `,
        )
        .get(refreshTokenHash) as Record<string, string> | undefined) ?? null;

    if (!row) {
      return null;
    }

    return {
      session: {
        id: row.s_id,
        user_id: row.s_user_id,
        token_hash: row.s_token_hash,
        refresh_token_hash: row.s_refresh_token_hash ?? null,
        expires_at: row.s_expires_at,
        created_at: row.s_created_at,
        last_used_at: row.s_last_used_at,
      },
      user: {
        id: row.u_id,
        email: row.u_email,
        nickname: row.u_nickname,
        password_hash: row.u_password_hash,
        role: row.u_role as UserRole,
        status: row.u_status as UserStatus,
        created_at: row.u_created_at,
        updated_at: row.u_updated_at,
        last_login_at: row.u_last_login_at ?? null,
      },
    };
  }

  touchSession(tokenHash: string) {
    this.db.prepare("UPDATE auth_sessions SET last_used_at = ? WHERE token_hash = ? AND last_used_at <= ?").run(nowIso(), tokenHash, new Date(Date.now() - 60_000).toISOString());
  }

  deleteSession(tokenHash: string) {
    this.db.prepare("DELETE FROM auth_sessions WHERE token_hash = ?").run(tokenHash);
  }

  deleteExpiredSessions() {
    this.db.prepare("DELETE FROM auth_sessions WHERE expires_at <= ?").run(nowIso());
  }

  upsertUserConfig(userId: string, keyVerification: string, keyVersion: number): UserConfigRecord {
    const now = nowIso();
    this.db
      .prepare(
        `
        INSERT INTO user_configs (user_id, key_verification, key_version, updated_at)
        VALUES (?, ?, ?, ?)
        ON CONFLICT(user_id) DO UPDATE SET
          key_verification = excluded.key_verification,
          key_version = excluded.key_version,
          updated_at = excluded.updated_at
      `,
      )
      .run(userId, keyVerification, keyVersion, now);

    return this.getUserConfig(userId)!;
  }

  getUserConfig(userId: string): UserConfigRecord | null {
    return (this.db.prepare("SELECT * FROM user_configs WHERE user_id = ?").get(userId) as UserConfigRecord | undefined) ?? null;
  }

  clearUserConfig(userId: string) {
    this.db.prepare("DELETE FROM user_configs WHERE user_id = ?").run(userId);
  }

  listSyncPage(input: ListSyncItemsInput) {
    return this.db.transaction(() => {
      const revision = this.syncPageRevision(input.ownerId, input.cursor);
      return { items: this.listSyncItems(input), revision };
    })();
  }

  private syncPageRevision(ownerId: string, cursor?: string): number {
    const row = this.db.prepare("SELECT revision FROM sync_revisions WHERE owner_id = ?")
      .get(ownerId) as { revision: number } | undefined;
    const revision = row?.revision ?? 0;
    if (cursor && decodeSyncCursor(cursor)[2] !== revision) {
      throw new SyncPageChangedError("分页期间数据已变化，请重试同步");
    }
    return revision;
  }

  private listSyncItems(input: ListSyncItemsInput): SyncDataRecord[] {
    const conditions = ["owner_id = ?"];
    const values: Array<string | number> = [input.ownerId];

    if (input.dataType) {
      conditions.push("data_type = ?");
      values.push(input.dataType);
    }

    if (input.since) {
      conditions.push("updated_at >= ?");
      values.push(input.since);
    }

    if (!input.includeDeleted) {
      conditions.push("deleted_at IS NULL");
    }

    if (input.cursor) {
      const [time, id] = decodeSyncCursor(input.cursor);
      conditions.push("(updated_at, id) < (?, ?)");
      values.push(time, id);
    }
    const sql = `
      SELECT *
      FROM sync_data
      WHERE ${conditions.join(" AND ")}
      ORDER BY updated_at DESC, id DESC LIMIT ?
    `;

    // Iterate instead of materializing up to 500 large ciphertexts at once.
    const items: SyncDataRecord[] = [];
    let bytes = 0;
    for (const row of this.db.prepare(sql).iterate(...values, (input.limit ?? 500) + 1)) {
      const item = row as SyncDataRecord;
      items.push(item);
      const size = syncItemBytes(item);
      if (size > SYNC_PAGE_BYTES) throw new SyncLimitError("历史同步项超过响应上限，请缩减该项");
      bytes += size;
      // Last item is a lookahead; the route only returns preceding items.
      if (bytes > SYNC_PAGE_BYTES && items.length > 1) break;
    }
    return items;
  }

  listSyncSummary(ownerId: string): SyncTypeSummary[] {
    return this.db.prepare(
      "SELECT data_type AS dataType, " +
      "SUM(CASE WHEN deleted_at IS NULL THEN 1 ELSE 0 END) AS active, " +
      "SUM(CASE WHEN deleted_at IS NULL THEN 0 ELSE 1 END) AS deleted " +
      "FROM sync_data WHERE owner_id = ? GROUP BY data_type ORDER BY data_type ASC"
    ).all(ownerId) as SyncTypeSummary[];
  }

  listSyncMetadata(input: {
    ownerId: string;
    dataType?: string;
    status: SyncItemStatus;
    limit: number;
    cursor?: string;
  }): { items: SyncMetadataRecord[]; revision: number } {
    return this.db.transaction(() => {
      const revision = this.syncPageRevision(input.ownerId, input.cursor);
      const conditions = ["owner_id = ?"];
      const values: Array<string | number> = [input.ownerId];
      if (input.dataType === "credential" || input.dataType === "certificate") {
        conditions.push("data_type IN ('credential', 'certificate')");
      } else if (input.dataType) {
        conditions.push("data_type = ?");
        values.push(input.dataType);
      }
      if (input.status === "active") conditions.push("deleted_at IS NULL");
      if (input.status === "deleted") conditions.push("deleted_at IS NOT NULL");
      if (input.cursor) {
        const [time, id] = decodeSyncCursor(input.cursor);
        conditions.push("(updated_at, id) < (?, ?)");
        values.push(time, id);
      }
      const rows = this.db.prepare(
        "SELECT " + SYNC_METADATA_COLUMNS + " FROM sync_data WHERE " + conditions.join(" AND ") +
        " ORDER BY updated_at DESC, id DESC LIMIT ?"
      ).all(...values, input.limit + 1) as SyncMetadataRecord[];
      return { items: rows, revision };
    })();
  }

  createSyncItem(input: CreateSyncItemInput): SyncDataRecord {
    return this.db.transaction(() => {
      enforceSyncQuota(this.db, input.ownerId, input.encryptedData);
      return this.insertSyncItem(input);
    }).immediate();
  }

  private insertSyncItem(input: CreateSyncItemInput): SyncDataRecord {
    const now = nowIso();
    const id = input.id ?? createId();

    this.db
      .prepare(
        `
        INSERT INTO sync_data (
          id, owner_id, data_type, name, encrypted_data, key_version, checksum, version, created_at, updated_at, deleted_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)
      `,
      )
      .run(id, input.ownerId, input.dataType, input.name, input.encryptedData, input.keyVersion, input.checksum, now, now);

    return this.getSyncItem(input.ownerId, id)!;
  }

  getSyncItem(ownerId: string, id: string): SyncDataRecord | null {
    return (
      this.db.prepare("SELECT * FROM sync_data WHERE owner_id = ? AND id = ?").get(ownerId, id) as SyncDataRecord | undefined
    ) ?? null;
  }

  updateSyncItem(input: UpdateSyncItemInput): SyncDataRecord | null {
    return this.db.transaction(() => {
      const old = this.getSyncItem(input.ownerId, input.id);
      if (!old || old.version !== input.version) return null;
      enforceSyncQuota(this.db, input.ownerId, input.encryptedData, old.encrypted_data);
      return this.replaceSyncItem(input);
    }).immediate();
  }

  private replaceSyncItem(input: UpdateSyncItemInput): SyncDataRecord | null {
    const now = nowIso();
    const result = this.db
      .prepare(
        `
        UPDATE sync_data
        SET
          encrypted_data = ?,
          name = ?,
          key_version = ?,
          checksum = ?,
          deleted_at = ?,
          version = version + 1,
          updated_at = ?
        WHERE owner_id = ? AND id = ? AND version = ?
      `,
      )
      .run(
        input.encryptedData,
        input.name,
        input.keyVersion,
        input.checksum,
        input.deletedAt ?? null,
        now,
        input.ownerId,
        input.id,
        input.version,
      );

    if (result.changes === 0) {
      return null;
    }

    return this.getSyncItem(input.ownerId, input.id);
  }

  softDeleteSyncItem(ownerId: string, id: string, version?: number): SyncDataRecord | null {
    const now = nowIso();
    const sql =
      version === undefined
        ? `
          UPDATE sync_data
          SET deleted_at = ?, version = version + 1, updated_at = ?
          WHERE owner_id = ? AND id = ?
        `
        : `
          UPDATE sync_data
          SET deleted_at = ?, version = version + 1, updated_at = ?
          WHERE owner_id = ? AND id = ? AND version = ?
        `;

    const args =
      version === undefined ? [now, now, ownerId, id] : [now, now, ownerId, id, version];

    const result = this.db.prepare(sql).run(...args);
    if (result.changes === 0) {
      return null;
    }

    return this.getSyncItem(ownerId, id);
  }

  restoreSyncItem(ownerId: string, id: string, version: number): SyncMetadataRecord | null {
    const item = this.db.prepare(
      "UPDATE sync_data SET deleted_at = NULL, version = version + 1, updated_at = ? " +
      "WHERE owner_id = ? AND id = ? AND version = ? AND deleted_at IS NOT NULL " +
      "RETURNING " + SYNC_METADATA_COLUMNS
    ).get(nowIso(), ownerId, id, version) as SyncMetadataRecord | undefined;
    return item ?? null;
  }

  clearSyncData(ownerId: string) {
    this.db.prepare("DELETE FROM sync_data WHERE owner_id = ?").run(ownerId);
  }

  listUsers(): AdminUserSummary[] {
    const rows = this.db
      .prepare(
        `
        SELECT
          u.*,
          COUNT(s.id) AS sync_item_count,
          CASE WHEN c.user_id IS NULL THEN 0 ELSE 1 END AS has_sync_config
        FROM users u
        LEFT JOIN sync_data s ON s.owner_id = u.id
        LEFT JOIN user_configs c ON c.user_id = u.id
        GROUP BY u.id
        ORDER BY u.created_at DESC
      `,
      )
      .all() as Array<UserRecord & { sync_item_count: number; has_sync_config: number }>;

    return rows.map((row) => ({
      ...toPublicUser(row),
      syncItemCount: row.sync_item_count,
      hasSyncConfig: row.has_sync_config === 1,
    }));
  }

  countOverview() {
    const users = this.db.prepare("SELECT COUNT(*) AS count FROM users").get() as { count: number };
    const activeUsers = this.db.prepare("SELECT COUNT(*) AS count FROM users WHERE status = 'active'").get() as {
      count: number;
    };
    const syncItems = this.db.prepare("SELECT COUNT(*) AS count FROM sync_data").get() as { count: number };
    const syncConfigs = this.db.prepare("SELECT COUNT(*) AS count FROM user_configs").get() as { count: number };

    return {
      users: users.count,
      activeUsers: activeUsers.count,
      syncItems: syncItems.count,
      syncConfigs: syncConfigs.count,
    };
  }

  updateUser(userId: string, patch: { role?: UserRole; status?: UserStatus; nickname?: string }): PublicUser | null {
    const updates: string[] = [];
    const values: Array<string> = [];

    if (patch.role) {
      updates.push("role = ?");
      values.push(patch.role);
    }

    if (patch.status) {
      updates.push("status = ?");
      values.push(patch.status);
    }

    if (patch.nickname !== undefined) {
      updates.push("nickname = ?");
      values.push(patch.nickname);
    }

    if (updates.length === 0) {
      const current = this.findUserById(userId);
      return current ? toPublicUser(current) : null;
    }

    updates.push("updated_at = ?");
    values.push(nowIso());
    values.push(userId);

    this.db.prepare(`UPDATE users SET ${updates.join(", ")} WHERE id = ?`).run(...values);
    const updated = this.findUserById(userId);
    return updated ? toPublicUser(updated) : null;
  }

  purgeUserData(userId: string) {
    this.clearSyncData(userId);
    this.clearUserConfig(userId);
  }

  ensureAdmin(email: string, passwordHash: string) {
    const normalizedEmail = email.trim().toLowerCase();
    const existing = this.findUserByEmail(normalizedEmail);

    if (!existing) {
      this.createUser(normalizedEmail, passwordHash, "admin", "active");
      return;
    }

    this.db
      .prepare("UPDATE users SET role = 'admin', status = 'active', updated_at = ? WHERE id = ?")
      .run(nowIso(), existing.id);
  }

  close() {
    this.db.close();
  }
}
