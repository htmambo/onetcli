import { z } from "zod";
import { DatabaseClient } from "../db/database.js";
import type { PublicUser, UserRecord } from "../types/models.js";
import { createOpaqueToken, hashPassword, sha256, verifyPassword } from "../utils/crypto.js";
import { plusHoursIso } from "../utils/time.js";

export const emailSchema = z.string().trim().min(3).max(255).email().transform((value) => value.toLowerCase());
export const passwordSchema = z.string().min(8).max(128);
export const nicknameSchema = z.string().trim().min(1).max(255);

export interface AuthSessionPayload {
  token: string;
  refreshToken: string;
  expiresAt: string;
  user: PublicUser;
}

export class AuthService {
  private nextSessionCleanup = 0;
  constructor(private readonly database: DatabaseClient, private readonly sessionTtlHours: number) {}

  async register(email: string, password: string): Promise<AuthSessionPayload> {
    const normalizedEmail = emailSchema.parse(email);
    passwordSchema.parse(password);

    if (this.database.findUserByEmail(normalizedEmail)) {
      throw new Error("该邮箱已注册");
    }

    const user = this.database.createUser(normalizedEmail, await hashPassword(password));
    const payload = this.createSessionForVerifiedUser(user);
    if (!payload) throw new Error("注册失败");
    return payload;
  }

  async login(email: string, password: string): Promise<AuthSessionPayload> {
    const normalizedEmail = emailSchema.parse(email);
    passwordSchema.parse(password);

    const user = this.database.findUserByEmail(normalizedEmail);
    if (!user || !(await verifyPassword(password, user.password_hash))) {
      throw new Error("邮箱或密码错误");
    }

    if (user.status !== "active") {
      throw new Error("账号已被禁用");
    }

    const payload = this.createSessionForVerifiedUser(user, true);
    if (!payload) throw new Error("邮箱或密码错误");
    return payload;
  }

  async changePassword(
    userId: string,
    currentPassword: string,
    nextPassword: string,
    currentTokenHash: string,
  ): Promise<void> {
    passwordSchema.parse(currentPassword);
    passwordSchema.parse(nextPassword);

    const user = this.database.findUserById(userId);
    if (!user || !(await verifyPassword(currentPassword, user.password_hash))) {
      throw new Error("当前密码错误");
    }

    const changed = this.database.updateUserPasswordAndRevokeOtherSessions(
      userId,
      user.password_hash,
      await hashPassword(nextPassword),
      currentTokenHash,
    );
    if (!changed) throw new Error("密码或会话状态已变化，请重新登录");
  }

  updateProfile(userId: string, nickname: string): PublicUser {
    const normalizedNickname = nicknameSchema.parse(nickname);
    const user = this.database.updateUser(userId, {
      nickname: normalizedNickname,
    });

    if (!user) {
      throw new Error("用户不存在");
    }

    return user;
  }

  authenticateBearerToken(token: string): { tokenHash: string; user: PublicUser } | null {
    this.pruneExpiredSessions();
    const tokenHash = sha256(token);
    const sessionWithUser = this.database.findSessionWithUserByTokenHash(tokenHash);
    if (!sessionWithUser) {
      return null;
    }

    if (sessionWithUser.user.status !== "active") {
      this.database.deleteSession(tokenHash);
      return null;
    }

    if (sessionWithUser.session.expires_at <= new Date().toISOString()) {
      this.database.deleteSession(tokenHash);
      return null;
    }

    this.database.touchSession(tokenHash);

    return {
      tokenHash,
      user: {
        id: sessionWithUser.user.id,
        email: sessionWithUser.user.email,
        nickname: sessionWithUser.user.nickname,
        role: sessionWithUser.user.role,
        status: sessionWithUser.user.status,
        createdAt: sessionWithUser.user.created_at,
        updatedAt: sessionWithUser.user.updated_at,
        lastLoginAt: sessionWithUser.user.last_login_at,
      },
    };
  }

  revokeSession(tokenHash: string) {
    this.database.deleteSession(tokenHash);
  }

  refresh(refreshToken: string): AuthSessionPayload {
    this.pruneExpiredSessions();
    const credentials = this.newSessionCredentials();
    const user = this.database.rotateSession(sha256(refreshToken), sha256(credentials.token), credentials.expiresAt, sha256(credentials.refreshToken));
    if (!user) throw new Error("刷新令牌无效");
    return { ...credentials, user };
  }

  private createSessionForVerifiedUser(verified: UserRecord, recordLogin = false): AuthSessionPayload | null {
    const credentials = this.newSessionCredentials();
    const user = this.database.createSessionForVerifiedUser(
      verified.id, verified.password_hash, sha256(credentials.token), credentials.expiresAt, recordLogin,
      sha256(credentials.refreshToken),
    );
    return user ? { ...credentials, user } : null;
  }

  private newSessionCredentials(): Omit<AuthSessionPayload, "user"> {
    const token = createOpaqueToken();
    const refreshToken = createOpaqueToken();
    return { token, refreshToken, expiresAt: plusHoursIso(this.sessionTtlHours) };
  }

  private pruneExpiredSessions() {
    if (Date.now() >= this.nextSessionCleanup) {
      this.database.deleteExpiredSessions();
      this.nextSessionCleanup = Date.now() + 60_000;
    }
  }
}
