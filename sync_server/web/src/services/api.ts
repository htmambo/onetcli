import type {
  AdminOverview,
  AdminUserSummary,
  AuthPayload,
  PublicUser,
  SyncConfig,
  SyncItem,
  SyncItemDeleteResult,
  SyncItemMetadata,
  SyncItemStatus,
  SyncTypeSummary,
} from "@/types/api";

const API_BASE = import.meta.env.VITE_API_BASE_URL ?? "";

export class ApiError extends Error {
  constructor(message: string, public readonly status: number) {
    super(message);
  }
}

type RequestOptions = RequestInit & {
  token?: string;
};

type SyncItemListOptions = {
  includeDeleted?: boolean;
};

type SyncMetadataOptions = {
  limit: number;
  status: SyncItemStatus;
  dataType?: string;
  cursor?: string;
  signal?: AbortSignal;
};

async function requestEnvelope<T>(path: string, options: RequestOptions = {}): Promise<{data:T; nextCursor?:string|null}> {
  const headers = new Headers(options.headers ?? {});

  if (!headers.has("Content-Type") && options.body) {
    headers.set("Content-Type", "application/json");
  }

  if (options.token) {
    headers.set("Authorization", `Bearer ${options.token}`);
  }

  const response = await fetch(`${API_BASE}${path}`, {
    ...options,
    headers,
  });

  const payload = (await response.json().catch(() => null)) as
    | { data?: T; nextCursor?:string|null; error?: { message?: string } }
    | null;

  if (!response.ok) {
    throw new ApiError(payload?.error?.message ?? "请求失败", response.status);
  }

  return {data:payload?.data as T, nextCursor:payload?.nextCursor};
}

async function request<T>(path: string, options: RequestOptions = {}): Promise<T> {
  return (await requestEnvelope<T>(path, options)).data;
}

export const api = {
  health() {
    return request<{ status: string; service: string; timestamp: string }>("/health");
  },

  register(email: string, password: string) {
    return request<AuthPayload>("/api/v1/auth/register", {
      method: "POST",
      body: JSON.stringify({ email, password }),
    });
  },

  login(email: string, password: string) {
    return request<AuthPayload>("/api/v1/auth/login", {
      method: "POST",
      body: JSON.stringify({ email, password }),
    });
  },

  me(token: string) {
    return request<PublicUser>("/api/v1/auth/me", {
      token,
    });
  },

  logout(token: string) {
    return request<{ success: boolean }>("/api/v1/auth/logout", {
      method: "POST",
      token,
    });
  },

  changePassword(token: string, currentPassword: string, nextPassword: string) {
    return request<{ success: boolean }>("/api/v1/auth/change-password", {
      method: "POST",
      token,
      body: JSON.stringify({
        currentPassword,
        nextPassword,
      }),
    });
  },

  updateProfile(token: string, nickname: string) {
    return request<PublicUser>("/api/v1/auth/profile", {
      method: "PATCH",
      token,
      body: JSON.stringify({
        nickname,
      }),
    });
  },

  getSyncConfig(token: string) {
    return request<SyncConfig | null>("/api/v1/sync/config", {
      token,
    });
  },

  putSyncConfig(token: string, keyVerification: string, keyVersion: number) {
    return request<SyncConfig>("/api/v1/sync/config", {
      method: "PUT",
      token,
      body: JSON.stringify({
        keyVerification,
        keyVersion,
      }),
    });
  },

  async listSyncItems(token: string, options: SyncItemListOptions = {}): Promise<SyncItem[]> {
    const params = new URLSearchParams({limit:"100"});
    if(options.includeDeleted === false) params.set("includeDeleted","false");
    const items: SyncItem[] = [];
    const seen = new Set<string>();
    let restarts = 0;
    for (;;) {
      let page: {data: SyncItem[]; nextCursor?: string|null};
      try {
        page = await requestEnvelope<SyncItem[]>(`/api/v1/sync/items?${params}`, {token});
      } catch (error) {
        if (error instanceof ApiError && error.status === 409 && restarts < 2) {
          restarts += 1; items.length = 0; seen.clear(); params.delete('cursor'); continue;
        }
        throw error;
      }
      items.push(...page.data);
      if (!page.nextCursor) return items;
      if (seen.has(page.nextCursor) || seen.size >= 1000) throw new ApiError("同步分页未前进", 502);
      seen.add(page.nextCursor); params.set("cursor",page.nextCursor);
    }
  },

  getSyncItem(token: string, id: string) {
    return request<SyncItem>(`/api/v1/sync/items/${id}`, {
      token,
    });
  },

  async getSyncSummary(token: string, signal?: AbortSignal) {
    const summary = await request<SyncTypeSummary[]>("/api/v1/sync/summary", { token, signal });
    if (!Array.isArray(summary)) throw new ApiError("同步概览响应格式无效", 502);
    return summary;
  },

  async listSyncMetadata(token: string, { limit, status, dataType, cursor, signal }: SyncMetadataOptions) {
    const params = new URLSearchParams({ limit: String(limit), status });
    if (dataType) params.set("dataType", dataType);
    if (cursor) params.set("cursor", cursor);
    const page = await requestEnvelope<SyncItemMetadata[]>(`/api/v1/sync/metadata?${params}`, { token, signal });
    if (!Array.isArray(page.data) || (page.nextCursor !== null && typeof page.nextCursor !== "string")) {
      throw new ApiError("同步列表响应格式无效", 502);
    }
    return page;
  },

  restoreSyncItemVersion(token: string, id: string, version: number) {
    return request<SyncItemMetadata>(`/api/v1/sync/items/${id}/restore`, {
      method: "PATCH",
      token,
      body: JSON.stringify({ version }),
    });
  },

  restoreSyncItem(token: string, item: SyncItem) {
    return request<SyncItem>(`/api/v1/sync/items/${item.id}`, {
      method: "PUT",
      token,
      body: JSON.stringify({
        name: item.name,
        encryptedData: item.encryptedData,
        keyVersion: item.keyVersion,
        checksum: item.checksum,
        version: item.version,
        deletedAt: null,
      }),
    });
  },

  deleteSyncItem(token: string, id: string, version?: number) {
    const searchParams = new URLSearchParams();
    if (version !== undefined) {
      searchParams.set("version", String(version));
    }

    const query = searchParams.toString();

    return request<SyncItemDeleteResult>(`/api/v1/sync/items/${id}${query ? `?${query}` : ""}`, {
      method: "DELETE",
      token,
    });
  },

  clearSyncData(token: string) {
    return request<{ success: boolean }>("/api/v1/sync/items", {
      method: "DELETE",
      token,
    });
  },

  getAdminOverview(token: string) {
    return request<AdminOverview>("/api/v1/admin/overview", {
      token,
    });
  },

  listAdminUsers(token: string) {
    return request<AdminUserSummary[]>("/api/v1/admin/users", {
      token,
    });
  },

  updateAdminUser(token: string, userId: string, patch: Partial<Pick<AdminUserSummary, "role" | "status">>) {
    return request<AdminUserSummary>(`/api/v1/admin/users/${userId}`, {
      method: "PATCH",
      token,
      body: JSON.stringify(patch),
    });
  },

  purgeAdminUserData(token: string, userId: string) {
    return request<{ success: boolean }>(`/api/v1/admin/users/${userId}/data`, {
      method: "DELETE",
      token,
    });
  },
};
