-- 20260326000003: 手动排序列与初始排序回填。
-- sort_order 补列改由迁移运行器按 add_columns 定义逐列执行（init.sql 已含该列，
-- 无条件 ALTER 会在全新库上因 duplicate column name 失败），本文件只保留回填逻辑。

WITH ranked_workspaces AS (
    SELECT
        id,
        ROW_NUMBER() OVER (
            ORDER BY updated_at DESC, id ASC
        ) - 1 AS row_num
    FROM workspaces
)
UPDATE workspaces
SET sort_order = (
    SELECT row_num
    FROM ranked_workspaces
    WHERE ranked_workspaces.id = workspaces.id
);

WITH ranked_connections AS (
    SELECT
        id,
        ROW_NUMBER() OVER (
            PARTITION BY workspace_id
            ORDER BY updated_at DESC, id ASC
        ) - 1 AS row_num
    FROM connections
)
UPDATE connections
SET sort_order = (
    SELECT row_num
    FROM ranked_connections
    WHERE ranked_connections.id = connections.id
);
