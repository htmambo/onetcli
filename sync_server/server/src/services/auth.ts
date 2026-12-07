import { z } from "zod";
import { DatabaseClient } from "../db/database.js";
import type { PublicUser } from "../types/models.js";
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
    return this.createSessionForUser(user.id);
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

    const payload = this.createSessionForUser(user.id);
    this.database.touchLastLogin(user.id);

    return payload;
  }

  async changePassword(
    userId: string,
    currentPassword: string,
    nextPassword: string,
    currentTokenHash: string,
  ): Promise<number> {
    passwordSchema.parse(currentPassword);
    passwordSchema.parse(nextPassword);

    const user = this.database.findUserById(userId);
    if (!user || !(await verifyPassword(currentPassword, user.password_hash))) {
      throw new Error("当前密码错误");
    }

    this.database.updateUserPasswordAndRevokeOtherSessions(
      userId,
      await hashPassword(nextPassword),
      currentTokenHash,
    );
    return this.database.countSessionsByUserId(userId);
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
    if (Date.now() >= this.nextSessionCleanup) {
      this.database.deleteExpiredSessions();
      this.nextSessionCleanup = Date.now() + 60_000;
    }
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
    const current = this.authenticateBearerToken(refreshToken);
    if (!current) {
      throw new Error("刷新令牌无效");
    }

    this.revokeSession(current.tokenHash);
    return this.createSessionForUser(current.user.id);
  }

  private createSessionForUser(userId: string): AuthSessionPayload {
    const user = this.database.findUserById(userId);
    if (!user) {
      throw new Error("用户不存在");
    }

    const token = createOpaqueToken();
    const tokenHash = sha256(token);
    const expiresAt = plusHoursIso(this.sessionTtlHours);
    this.database.createSession(userId, tokenHash, expiresAt);

    return {
      token,
      refreshToken: token,
      expiresAt,
      user: {
        id: user.id,
        email: user.email,
        nickname: user.nickname,
        role: user.role,
        status: user.status,
        createdAt: user.created_at,
        updatedAt: user.updated_at,
        lastLoginAt: user.last_login_at,
      },
    };
  }
}
