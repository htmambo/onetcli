-- S-1: access token 与 refresh token 分离
-- 为现有会话添加 refresh_token_hash 列；旧行补 NULL，刷新时会被 rotateSession 替换。
ALTER TABLE auth_sessions ADD COLUMN refresh_token_hash TEXT;
CREATE INDEX IF NOT EXISTS idx_auth_sessions_refresh_token_hash ON auth_sessions(refresh_token_hash);
