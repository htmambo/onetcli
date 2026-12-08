import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test, { type TestContext } from "node:test";
import Database from "better-sqlite3";
import { env } from "../config/env.js";
import { resetPasswordForEmail } from "../scripts/reset-password.js";
import { AuthService } from "../services/auth.js";
import { sha256 } from "../utils/crypto.js";
import { plusHoursIso } from "../utils/time.js";
import { DatabaseClient } from "./database.js";

function createFixture(t: TestContext) {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "sync-auth-transactions-"));
  const dbPath = path.join(directory, "test.db");
  const db = new DatabaseClient(dbPath, env.migrationsPath);
  const raw = new Database(dbPath);
  t.after(() => {
    raw.close();
    db.close();
    fs.rmSync(directory, { recursive: true, force: true });
  });
  return { db, raw };
}

test("refresh keeps the original session when its replacement cannot be written", async (t) => {
  const { db, raw } = createFixture(t);
  const auth = new AuthService(db, 1);
  const session = await auth.register("refresh@example.com", "initial-fixture-password");
  raw.exec("CREATE TRIGGER reject_session_insert BEFORE INSERT ON auth_sessions " +
    "BEGIN SELECT RAISE(ABORT, 'injected insert failure'); END");

  assert.throws(() => auth.refresh(session.refreshToken), /injected insert failure/);
  assert.equal(auth.authenticateBearerToken(session.token)?.user.id, session.user.id);

  raw.exec("DROP TRIGGER reject_session_insert");
  const refreshed = auth.refresh(session.refreshToken);
  assert.notEqual(refreshed.token, refreshed.refreshToken);
  assert.equal(refreshed.user.id, session.user.id);
  assert.equal(auth.authenticateBearerToken(session.token), null);
  assert.throws(() => auth.refresh(session.refreshToken), /刷新令牌无效/);
  assert.equal(auth.authenticateBearerToken(refreshed.token)?.user.id, session.user.id);
});

test("refresh revokes a session presented while its user is disabled", (t) => {
  const { db } = createFixture(t);
  const user = db.createUser("disabled@example.invalid", "fixture-hash");
  const current = sha256("fixture-session");
  const replacement = sha256("replacement-session");
  const expiresAt = plusHoursIso(1);
  assert.ok(db.createSessionForVerifiedUser(user.id, user.password_hash, current, expiresAt));

  db.updateUser(user.id, { status: "disabled" });
  assert.equal(db.rotateSession(current, replacement, expiresAt), null);
  assert.equal(db.findSessionWithUserByTokenHash(current), null);
});

test("session issuance requires the current credential snapshot and an active user", (t) => {
  const { db } = createFixture(t);
  const user = db.createUser("snapshot@example.com", "old-credential-snapshot");
  const expiresAt = plusHoursIso(1);
  const issue = (snapshot: string) => db.createSessionForVerifiedUser(user.id, snapshot, sha256("fixture-session"), expiresAt);

  assert.equal(db.resetUserPasswordAndRevokeSessions(user.id, "new-credential-snapshot"), 0);
  assert.equal(issue(user.password_hash), null);
  db.updateUser(user.id, { status: "disabled" });
  assert.equal(issue("new-credential-snapshot"), null);
  db.updateUser(user.id, { status: "active" });
  assert.equal(issue("new-credential-snapshot")?.id, user.id);
});

test("password reset rolls back when existing sessions cannot be revoked", async (t) => {
  const { db, raw } = createFixture(t);
  const auth = new AuthService(db, 1);
  const session = await auth.register("reset@example.com", "initial-fixture-password");
  const snapshot = db.findUserById(session.user.id)?.password_hash;
  assert.ok(snapshot);
  raw.exec("CREATE TRIGGER reject_session_delete BEFORE DELETE ON auth_sessions " +
    "BEGIN SELECT RAISE(ABORT, 'injected delete failure'); END");

  await assert.rejects(resetPasswordForEmail(db, session.user.email, "replacement-fixture-password"), /injected delete failure/);
  assert.equal(db.findUserById(session.user.id)?.password_hash, snapshot);
  assert.equal(auth.authenticateBearerToken(session.token)?.user.id, session.user.id);
});

test("password changes require both a matching snapshot and a live session for that user", (t) => {
  const { db, raw } = createFixture(t);
  const user = db.createUser("change@example.com", "current-credential-snapshot");
  const other = db.createUser("other@example.com", "other-credential-snapshot");
  const live = sha256("live-fixture-session");
  const second = sha256("second-fixture-session");
  const expired = sha256("expired-fixture-session");
  const unrelated = sha256("unrelated-fixture-session");
  assert.ok(db.createSessionForVerifiedUser(user.id, user.password_hash, live, plusHoursIso(1)));
  assert.ok(db.createSessionForVerifiedUser(user.id, user.password_hash, second, plusHoursIso(1)));
  assert.ok(db.createSessionForVerifiedUser(user.id, user.password_hash, expired, plusHoursIso(-1)));
  assert.ok(db.createSessionForVerifiedUser(other.id, other.password_hash, unrelated, plusHoursIso(1)));

  const change = (snapshot: string, tokenHash: string) =>
    db.updateUserPasswordAndRevokeOtherSessions(user.id, snapshot, "next-credential-snapshot", tokenHash);
  assert.equal(change("stale-credential-snapshot", live), false);
  assert.equal(change(user.password_hash, expired), false);
  assert.equal(change(user.password_hash, unrelated), false);
  assert.equal(db.findUserById(user.id)?.password_hash, user.password_hash);

  raw.exec("CREATE TRIGGER reject_session_delete BEFORE DELETE ON auth_sessions " +
    "BEGIN SELECT RAISE(ABORT, 'injected delete failure'); END");
  assert.throws(() => change(user.password_hash, live), /injected delete failure/);
  assert.equal(db.findUserById(user.id)?.password_hash, user.password_hash);
  assert.ok(db.findSessionWithUserByTokenHash(second));

  raw.exec("DROP TRIGGER reject_session_delete");
  assert.equal(change(user.password_hash, live), true);
  assert.equal(db.findUserById(user.id)?.password_hash, "next-credential-snapshot");
  assert.ok(db.findSessionWithUserByTokenHash(live));
  assert.ok(db.findSessionWithUserByTokenHash(unrelated));
  assert.equal(db.findSessionWithUserByTokenHash(second), null);
  assert.equal(db.findSessionWithUserByTokenHash(expired), null);
});
