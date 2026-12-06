import fs from "node:fs";
import path from "node:path";
import type Database from "better-sqlite3";

const MAX_LOCK_RETRIES = 5;
const retrySleepArray = new Int32Array(new SharedArrayBuffer(4));

function isLockError(error: unknown): boolean {
  const code = (error as { code?: string }).code;
  return code === "SQLITE_LOCKED" || code === "SQLITE_BUSY" || code?.startsWith("SQLITE_BUSY_") === true;
}

function runWithLockRetry<T>(operation: () => T): T {
  for (let attempt = 0; ; attempt += 1) {
    try {
      return operation();
    } catch (error) {
      if (!isLockError(error) || attempt >= MAX_LOCK_RETRIES) {
        throw error;
      }

      // 迁移只发生在启动阶段；busy_timeout 之后做短暂退避，避免并发启动立即失败。
      Atomics.wait(retrySleepArray, 0, 0, 25 * 2 ** attempt);
    }
  }
}

export function runMigrations(db: Database.Database, migrationsPath: string) {
  const initialize = db.transaction(() => {
    db.exec(`
      CREATE TABLE IF NOT EXISTS _migrations (
        version TEXT PRIMARY KEY,
        applied_at TEXT NOT NULL
      );
    `);
  }).immediate;
  runWithLockRetry(initialize);

  const files = fs
    .readdirSync(migrationsPath)
    .filter((file) => file.endsWith(".sql"))
    .sort();

  const applyMigration = db.transaction((file: string, sql: string) => {
    const applied = db
      .prepare("SELECT COUNT(*) as count FROM _migrations WHERE version = ?")
      .get(file) as { count: number };

    if (applied.count > 0) {
      return;
    }

    db.exec(sql);
    db.prepare("INSERT INTO _migrations (version, applied_at) VALUES (?, ?)").run(file, new Date().toISOString());
  }).immediate;

  for (const file of files) {
    const sql = fs.readFileSync(path.join(migrationsPath, file), "utf8");
    runWithLockRetry(() => applyMigration(file, sql));
  }
}
