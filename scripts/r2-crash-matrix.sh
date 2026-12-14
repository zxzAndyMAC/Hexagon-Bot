#!/usr/bin/env bash
# R2 §10.4 crash/recovery 闸：R1 11 行+R2 crash-triple 10 行三连零 flake
#（spec v1.10 覆盖形状重划——crash-triple 10 行/single-pass 8 行，
# single-pass 不受三连纪律约束）。行→测试+gate class 机读映射=
# scripts/crash_matrix_manifest.json，双向对齐机检=
# scripts/check-crash-manifest.sh（漂移即红）。R1 11 行=p4_tests；
# crash-triple 承载：MIDSTREAM 两(r2p1)+LOSER-SETTLE 一承载(r2p2)+
# CANCEL-STREAM/EXPIRY-RACE/CLOCK-SKEW(r2p4)+EXPORTER-LAG/RUNTIME-
# STOP-SCAN(r2p5)+GHOST-RECONCILE/FLIPFLOP-BUDGET(api kernel_seam_tests)。
# 模块级三连绿蕴涵矩阵行三连绿（超集跑法）。
# 用法: scripts/r2-crash-matrix.sh <artifact_dir>
set -u
OUT="${1:-/tmp/r2-crash-matrix}"
mkdir -p "$OUT"
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
echo '{"phase":"start","ts":'"$(date +%s)"'}' > "$OUT/results.jsonl"
FAIL=0
for round in 1 2 3; do
  echo "== round $round =="
  if nice -n 15 cargo test -p hexagon-core --lib kernel::p4_tests -- --test-threads=2 > "$OUT/p4-r$round.log" 2>&1 \
  && nice -n 15 cargo test -p hexagon-core --lib kernel::r2p4_tests -- --test-threads=2 > "$OUT/r2p4-r$round.log" 2>&1 \
  && nice -n 15 cargo test -p hexagon-core --lib kernel::r2p1_tests -- --test-threads=2 > "$OUT/r2p1-r$round.log" 2>&1 \
  && nice -n 15 cargo test -p hexagon-core --lib kernel::r2p2_tests -- --test-threads=2 > "$OUT/r2p2-r$round.log" 2>&1 \
  && nice -n 15 cargo test -p hexagon-core --lib kernel::r2p5_tests -- --test-threads=2 > "$OUT/r2p5-r$round.log" 2>&1 \
  && nice -n 15 cargo test -p hexagon-core --lib api::kernel_seam_tests -- --test-threads=2 > "$OUT/seam-r$round.log" 2>&1; then
    echo '{"round":'"$round"',"pass":true}' >> "$OUT/results.jsonl"
  else
    echo '{"round":'"$round"',"pass":false}' >> "$OUT/results.jsonl"
    FAIL=1
  fi
done
echo '{"phase":"done","pass":'"$([ $FAIL -eq 0 ] && echo true || echo false)"'}' >> "$OUT/results.jsonl"
[ $FAIL -eq 0 ] && echo "CRASH MATRIX 3/3 PASS" || echo "CRASH MATRIX FLAKE/FAIL — see $OUT"
