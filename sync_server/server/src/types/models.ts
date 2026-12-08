export interface UserRecord {
  id: string;
  email: string;
  nickname: string;
  password_hash: string;
  role: "admin" | "user";
  status: "active" | "disabled";
  created_at: string;
  updated_at: string;
  last_login_at: string | null;
}

export interface SessionRecord {
  id: string;
  user_id: string;
  token_hash: string;
  refresh_token_hash: string | null;
  expires_at: string;
  created_at: string;
  last_used_at: string;
}

export interface UserConfigRecord {
  id: number;
  user_id: string;
  key_verification: string;
  key_version: number;
  updated_at: string;
}

export interface SyncDataRecord {
  id: string;
  owner_id: string;
  data_type: string;
  name: string;
  encrypted_data: string;
  key_version: number;
  checksum: string;
  version: number;
  created_at: string;
  updated_at: string;
  deleted_at: string | null;
}

export type SyncMetadataRecord = Pick<SyncDataRecord,
  "id" | "data_type" | "name" | "key_version" | "version" | "updated_at" | "deleted_at"
>;

export interface SyncTypeSummary {
  dataType: string;
  active: number;
  deleted: number;
}

export interface PublicUser {
  id: string;
  email: string;
  nickname: string;
  role: "admin" | "user";
  status: "active" | "disabled";
  createdAt: string;
  updatedAt: string;
  lastLoginAt: string | null;
}

export interface AdminUserSummary extends PublicUser {
  syncItemCount: number;
  hasSyncConfig: boolean;
}
