import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import Database from "better-sqlite3";
import { runMigrations } from "./migrations.js";

function createFixture(t: test.TestContext) {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "sync-server-migrations-"));
  const migrationsPath = path.join(directory, "migrations");
  fs.mkdirSync(migrationsPath);
  const dbPath = path.join(directory, "test.db");
  t.after(() => fs.rmSync(directory, { recursive: true, force: true }));
  return { directory, migrationsPath, dbPath };
}

function migrationCount(db: Database.Database): number {
  return (db.prepare("SELECT COUNT(*) AS count FROM _migrations").get() as { count: number }).count;
}

test("迁移 SQL 失败时 SQL 与版本记录一起回滚，修复后可重试", (t) => {
  const { migrationsPath, dbPath } = createFixture(t);
  const file = path.join(migrationsPath, "001_widgets.sql");
  fs.writeFileSync(file, "CREATE TABLE widgets (id INTEGER PRIMARY KEY); INVALID SQL;");
  const db = new Database(dbPath);

  try {
    assert.throws(() => runMigrations(db, migrationsPath));
    assert.deepEqual(db.prepare("SELECT COUNT(*) AS count FROM sqlite_master WHERE name = 'widgets'").get(), { count: 0 });
    assert.equal(migrationCount(db), 0);

    fs.writeFileSync(file, "CREATE TABLE widgets (id INTEGER PRIMARY KEY);");
    runMigrations(db, migrationsPath);
    assert.equal(migrationCount(db), 1);
  } finally {
    db.close();
  }
});

test("重复执行迁移保持幂等", (t) => {
  const { migrationsPath, dbPath } = createFixture(t);
  fs.writeFileSync(path.join(migrationsPath, "001_widgets.sql"), "CREATE TABLE widgets (id INTEGER PRIMARY KEY);");
  const db = new Database(dbPath);

  try {
    runMigrations(db, migrationsPath);
    const first = db.prepare("SELECT applied_at FROM _migrations").get();
    runMigrations(db, migrationsPath);
    assert.equal(migrationCount(db), 1);
    assert.deepEqual(db.prepare("SELECT applied_at FROM _migrations").get(), first);
  } finally {
    db.close();
  }
});

test("并发初始化遇到 SQLITE_BUSY 时重试且仅记录一次版本", async (t) => {
  const { directory, migrationsPath, dbPath } = createFixture(t);
  fs.writeFileSync(path.join(migrationsPath, "001_widgets.sql"), "CREATE TABLE widgets (id INTEGER PRIMARY KEY);");
  fs.mkdirSync(path.join(directory, "empty"));
  const db = new Database(dbPath);
  runMigrations(db, path.join(directory, "empty"));
  db.pragma("busy_timeout = 50");
  db.exec("BEGIN IMMEDIATE");

  const readyPath = path.join(directory, "ready");
  const migrationsModule = new URL("./migrations.ts", import.meta.url).href;
  const script = `
    import fs from "node:fs";
    import Database from "better-sqlite3";
    import { runMigrations } from ${JSON.stringify(migrationsModule)};
    const db = new Database(process.argv[1]);
    db.pragma("busy_timeout = 50");
    fs.writeFileSync(process.argv[3], "ready");
    runMigrations(db, process.argv[2]);
    db.close();
  `;
  const child = execFile(
    process.execPath,
    ["--import", "tsx/esm", "--input-type=module", "--eval", script, dbPath, migrationsPath, readyPath],
    { cwd: path.resolve(new URL("..", import.meta.url).pathname, ".."), timeout: 10_000 },
  );
  const completed = new Promise<void>((resolve, reject) => {
    child.once("error", reject);
    child.once("exit", (code, signal) => {
      if (code === 0) resolve();
      else reject(new Error(`migration child failed: code=${code}, signal=${signal}`));
    });
  });
  child.stderr?.on("data", () => {});

  try {
    const deadline = Date.now() + 5_000;
    while (!fs.existsSync(readyPath)) {
      if (Date.now() > deadline) throw new Error("migration child did not become ready");
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
    await new Promise((resolve) => setTimeout(resolve, 125));
    db.exec("COMMIT");
    await completed;
    assert.equal(migrationCount(db), 1);
    assert.deepEqual(db.prepare("SELECT COUNT(*) AS count FROM sqlite_master WHERE name = 'widgets'").get(), { count: 1 });
  } finally {
    if (db.inTransaction) db.exec("ROLLBACK");
    child.kill();
    db.close();
    await completed.catch(() => {});
  }
});
