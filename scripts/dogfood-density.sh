#!/bin/bash
# dogfood 审批密度监测（R2-FLIP 批次件 3，rearch-r2-spec §194 发布翻转配套）。
# 最小可行仪表：从 kernel 权限账本+legacy pending_questions 提取审批密度。
# 数据源设计：kernel_permissions 是 kernel 纪元唯一权威（state 五词表+
# created/decision_wall_ms 双时间戳，密度与裁决延迟同表可算）；legacy 纪元
# 走 pending_questions kind='permission'。不用 events 表导出投影——投影
# 是 UI 读模型，监测必须读权威源防投影 lag 粉饰。
# 用法：scripts/dogfood-density.sh [path-to-state.db] [窗口小时数，默认 24]
# 无参数时取 cwd 最近 .hexagon/state.db。只读查询，不写库。

set -euo pipefail

DB="${1:-.hexagon/state.db}"
HOURS="${2:-24}"

if [ ! -f "$DB" ]; then
    echo "FATAL: db not found: $DB" >&2
    exit 2
fi

SINCE_MS=$(( ($(date +%s) - HOURS * 3600) * 1000 ))

echo "=== dogfood permission density ==="
echo "db: $DB | window: ${HOURS}h | since epoch-ms: $SINCE_MS"
echo

echo "--- kernel era: ask distribution by state (window) ---"
sqlite3 -header -column "$DB" "
SELECT state, COUNT(*) AS n,
       printf('%.1f', COUNT(*) * 1.0 / MAX(1, (${HOURS}))) AS per_hour
FROM kernel_permissions
WHERE created_wall_ms >= $SINCE_MS
GROUP BY state ORDER BY n DESC;"

echo
echo "--- kernel era: asks per turn (window) ---"
sqlite3 -header -column "$DB" "
SELECT COUNT(DISTINCT p.permission_id) AS asks,
       COUNT(DISTINCT p.turn_id) AS turns_with_asks,
       (SELECT COUNT(*) FROM kernel_events
         WHERE kind='turn_admitted' AND wall_ms >= $SINCE_MS) AS turns_total,
       printf('%.2f', COUNT(DISTINCT p.permission_id) * 1.0 /
         MAX(1, (SELECT COUNT(*) FROM kernel_events
                  WHERE kind='turn_admitted' AND wall_ms >= $SINCE_MS))) AS asks_per_turn
FROM kernel_permissions p
WHERE p.created_wall_ms >= $SINCE_MS;"

echo
echo "--- kernel era: decision latency seconds (resolved in window) ---"
sqlite3 -header -column "$DB" "
SELECT COUNT(*) AS resolved,
       printf('%.1f', AVG((decision_wall_ms - created_wall_ms) / 1000.0)) AS avg_s,
       printf('%.1f', MAX((decision_wall_ms - created_wall_ms) / 1000.0)) AS max_s
FROM kernel_permissions
WHERE created_wall_ms >= $SINCE_MS AND decision_wall_ms IS NOT NULL;"

echo
echo "--- kernel era: top asked tools (window) ---"
sqlite3 -header -column "$DB" "
SELECT json_extract(e.payload_json,'\$.tool_name') AS tool, COUNT(*) AS n
FROM kernel_permissions p
JOIN kernel_events e ON e.project_id=p.project_id AND e.seq=p.request_event_seq
WHERE p.created_wall_ms >= $SINCE_MS
GROUP BY tool ORDER BY n DESC LIMIT 8;" 2>/dev/null || \
sqlite3 -header -column "$DB" "
SELECT 'tool extraction unavailable (request_event_seq join shape)' AS note, COUNT(*) AS rows
FROM kernel_permissions WHERE created_wall_ms >= $SINCE_MS;"

echo
echo "--- kernel era: currently pending (all time, dogfood 挂起积压面) ---"
sqlite3 -header -column "$DB" "
SELECT COUNT(*) AS pending_now,
       printf('%.1f', AVG(($(date +%s) * 1000 - created_wall_ms) / 60000.0)) AS avg_age_min
FROM kernel_permissions WHERE state='pending';"

echo
echo "--- legacy era: permission questions by state (window) ---"
sqlite3 -header -column "$DB" "
SELECT state, COUNT(*) AS n
FROM pending_questions
WHERE kind='permission'
  AND created_at >= datetime('now', '-${HOURS} hours')
GROUP BY state;"

echo
echo "--- mode 现状（路由证据面） ---"
sqlite3 -header -column "$DB" "
SELECT project_id, COALESCE(mode_r2, mode) AS effective_mode, updated_by,
       datetime(updated_wall_ms/1000, 'unixepoch') AS updated_at
FROM kernel_runtime_modes;"
