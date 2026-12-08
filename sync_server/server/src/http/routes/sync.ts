import type { FastifyError, FastifyInstance, FastifyReply, FastifyRequest } from "fastify";
import { z } from "zod";
import { requireAuth } from "../plugins/auth.js";
import type { SyncDataRecord, SyncMetadataRecord } from "../../types/models.js";
import { sendError } from "../../utils/http.js";
import { SyncLimitError, SyncPageChangedError, decodeSyncCursor, syncItemBytes, SYNC_PAGE_BYTES } from "../../db/sync_limits.js";
import { createRateLimiter } from "../../utils/rateLimiter.js";
import { parseSince } from "../../utils/time.js";

const configSchema = z.object({
  keyVerification: z.string().min(1).max(4096),
  keyVersion: z.number().int().min(1),
});

const createSyncItemSchema = z.object({
  id: z.string().uuid().optional(),
  dataType: z.string().min(1).max(50),
  name: z.string().trim().max(255).default(""),
  encryptedData: z.string().min(1),
  keyVersion: z.number().int().min(1),
  checksum: z.string().max(256).default(""),
});

const updateSyncItemSchema = z.object({
  name: z.string().trim().max(255).default(""),
  encryptedData: z.string().min(1),
  keyVersion: z.number().int().min(1),
  checksum: z.string().max(256).default(""),
  version: z.number().int().min(1),
  deletedAt: z.string().datetime().nullable().optional(),
});

const syncMetadataQuerySchema = z.object({
  limit: z.coerce.number().int().min(1).max(100).default(20),
  status: z.enum(["active", "deleted", "all"]).default("active"),
  dataType: z.string().min(1).max(50).optional(),
  cursor: z.string().min(1).max(1024).optional(),
});
const restoreSyncItemSchema = z.object({ version: z.number().int().positive() });

function toSyncItemResponse(item: SyncDataRecord) {
  return {
    id: item.id,
    ownerId: item.owner_id,
    dataType: item.data_type,
    name: item.name,
    encryptedData: item.encrypted_data,
    keyVersion: item.key_version,
    checksum: item.checksum,
    version: item.version,
    createdAt: item.created_at,
    updatedAt: item.updated_at,
    deletedAt: item.deleted_at,
  };
}

function toSyncMetadataResponse(item: SyncMetadataRecord) {
  return {
    id: item.id,
    dataType: item.data_type,
    name: item.name,
    keyVersion: item.key_version,
    version: item.version,
    updatedAt: item.updated_at,
    deletedAt: item.deleted_at,
  };
}

function handleSyncError(error: FastifyError, _request: FastifyRequest, reply: FastifyReply) {
  if (error instanceof SyncPageChangedError) return sendError(reply, 409, "分页期间数据已变化，请重新同步");
  if (error instanceof SyncLimitError) return sendError(reply, 413, "同步数据超过限制，请缩减数据或联系管理员");
  if (error.code === "FST_ERR_CTP_BODY_TOO_LARGE") return sendError(reply, 413, "请求内容过大");
  if (error.code === "FST_ERR_CTP_INVALID_JSON_BODY" || error.code === "FST_ERR_CTP_EMPTY_JSON_BODY") {
    return sendError(reply, 400, "请求内容必须为有效 JSON");
  }
  return sendError(reply, 500, "同步服务暂时不可用");
}

export async function registerSyncRoutes(app: FastifyInstance) {
  const limiter = createRateLimiter({ max: 600, windowMs: 60_000 });
  const syncAuth: typeof requireAuth = async (request, reply) => {
    await requireAuth(request, reply);
    if (reply.sent || !request.authUser) return;
    const decision = limiter.check(request.authUser.id);
    if (!decision.allowed) {
      reply.header("retry-after", decision.retryAfterSeconds);
      return sendError(reply, 429, "同步请求过于频繁");
    }
  };
  const options = { preHandler: syncAuth, errorHandler: handleSyncError };
  app.get("/api/v1/sync/config", options, async (request) => {
    const config = app.database.getUserConfig(request.authUser!.id);
    return {
      data: config
        ? {
            keyVerification: config.key_verification,
            keyVersion: config.key_version,
            updatedAt: config.updated_at,
          }
        : null,
    };
  });

  app.get("/api/v1/sync/summary", options, async (request) => {
    return { data: app.database.listSyncSummary(request.authUser!.id) };
  });

  app.get("/api/v1/sync/metadata", options, async (request, reply) => {
    const parsed = syncMetadataQuerySchema.safeParse(request.query);
    if (!parsed.success) return sendError(reply, 400, "无效的元数据分页参数");
    try {
      if (parsed.data.cursor) decodeSyncCursor(parsed.data.cursor);
    } catch {
      return sendError(reply, 400, "无效的同步游标");
    }
    const page = app.database.listSyncMetadata({ ownerId: request.authUser!.id, ...parsed.data });
    const hasMore = page.items.length > parsed.data.limit;
    const items = hasMore ? page.items.slice(0, -1) : page.items;
    const last = items.at(-1);
    const nextCursor = hasMore && last ? Buffer.from(JSON.stringify([last.updated_at, last.id, page.revision])).toString("base64url") : null;
    return { data: items.map(toSyncMetadataResponse), nextCursor };
  });

  app.put("/api/v1/sync/config", options, async (request, reply) => {
    const parsed = configSchema.safeParse(request.body);
    if (!parsed.success) {
      return sendError(reply, 400, parsed.error.issues[0]?.message ?? "请求参数错误");
    }

    const config = app.database.upsertUserConfig(
      request.authUser!.id,
      parsed.data.keyVerification,
      parsed.data.keyVersion,
    );

    return {
      data: {
        keyVerification: config.key_verification,
        keyVersion: config.key_version,
        updatedAt: config.updated_at,
      },
    };
  });

  app.get("/api/v1/sync/items", options, async (request, reply) => {
    const query = request.query as Record<string, string | undefined>;
    const paged = query.limit !== undefined || query.cursor !== undefined;
    const limit = Number(query.limit ?? (paged ? 100 : 500));
    if (!Number.isInteger(limit) || limit < 1 || limit > 500) return sendError(reply, 400, "limit 必须为 1–500");
    let since: string | undefined;
    try {
      if (query.cursor) decodeSyncCursor(query.cursor);
      since = parseSince(query.since);
      if (query.since && since === undefined) return sendError(reply, 400, "无效的同步时间");
    } catch {
      return sendError(reply, 400, "无效的同步查询");
    }
    const {items, revision} = app.database.listSyncPage({ ownerId: request.authUser!.id,
      dataType: query.dataType, since,
      includeDeleted: query.includeDeleted !== "false", limit, cursor: query.cursor });
    const bytes = items.reduce((sum, item) => sum + syncItemBytes(item), 0);
    const hasMore = items.length > limit || (bytes > SYNC_PAGE_BYTES && items.length > 1);
    if (!paged && hasMore) return sendError(reply, 413, "请升级客户端以分页获取同步数据");
    const page = hasMore ? items.slice(0, -1) : items;
    const last = page.at(-1);
    const nextCursor = hasMore && last ? Buffer.from(JSON.stringify([last.updated_at, last.id, revision])).toString("base64url") : null;
    return { data: page.map(toSyncItemResponse), ...(paged ? { nextCursor } : {}) };
  });

  app.get("/api/v1/sync/items/:id", options, async (request, reply) => {
    const params = request.params as { id: string };
    const item = app.database.getSyncItem(request.authUser!.id, params.id);

    if (!item) {
      return sendError(reply, 404, "同步项不存在");
    }

    return {
      data: toSyncItemResponse(item),
    };
  });

  app.post("/api/v1/sync/items", options, async (request, reply) => {
    const parsed = createSyncItemSchema.safeParse(request.body);
    if (!parsed.success) {
      return sendError(reply, 400, parsed.error.issues[0]?.message ?? "请求参数错误");
    }

    const item = app.database.createSyncItem({
      id: parsed.data.id,
      ownerId: request.authUser!.id,
      dataType: parsed.data.dataType,
      name: parsed.data.name,
      encryptedData: parsed.data.encryptedData,
      keyVersion: parsed.data.keyVersion,
      checksum: parsed.data.checksum,
    });

    return reply.status(201).send({
      data: toSyncItemResponse(item),
    });
  });

  app.put("/api/v1/sync/items/:id", options, async (request, reply) => {
    const parsed = updateSyncItemSchema.safeParse(request.body);
    if (!parsed.success) {
      return sendError(reply, 400, parsed.error.issues[0]?.message ?? "请求参数错误");
    }

    const params = request.params as { id: string };
    const item = app.database.updateSyncItem({
      id: params.id,
      ownerId: request.authUser!.id,
      name: parsed.data.name,
      encryptedData: parsed.data.encryptedData,
      keyVersion: parsed.data.keyVersion,
      checksum: parsed.data.checksum,
      version: parsed.data.version,
      deletedAt: parsed.data.deletedAt,
    });

    if (!item) {
      return sendError(reply, 409, "版本冲突或同步项不存在");
    }

    return {
      data: toSyncItemResponse(item),
    };
  });

  app.patch("/api/v1/sync/items/:id/restore", options, async (request, reply) => {
    const parsed = restoreSyncItemSchema.safeParse(request.body);
    if (!parsed.success) return sendError(reply, 400, "无效的记录版本");

    const { id } = request.params as { id: string };
    const item = app.database.restoreSyncItem(request.authUser!.id, id, parsed.data.version);
    if (!item) return sendError(reply, 409, "版本冲突或同步项不存在");
    return { data: toSyncMetadataResponse(item) };
  });

  app.delete("/api/v1/sync/items/:id", options, async (request, reply) => {
    const params = request.params as { id: string };
    const query = request.query as { version?: string };
    const version =
      query.version && /^\d+$/.test(query.version) ? Number(query.version) : undefined;

    const item = app.database.softDeleteSyncItem(request.authUser!.id, params.id, version);
    if (!item) {
      return sendError(reply, 409, "版本冲突或同步项不存在");
    }

    return {
      data: {
        success: true,
        item: {
          id: item.id,
          version: item.version,
          deletedAt: item.deleted_at,
          updatedAt: item.updated_at,
        },
      },
    };
  });

  app.delete("/api/v1/sync/items", options, async (request) => {
    app.database.clearSyncData(request.authUser!.id);
    app.database.clearUserConfig(request.authUser!.id);

    return {
      data: {
        success: true,
      },
    };
  });
}
