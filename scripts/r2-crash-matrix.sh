#!/usr/bin/env bash
# R2 §10.4 crash/recovery 闸：R1 11 行+R2 8 mandatory 三轮零 flake。
# 矩阵行测试承载分布（2026-12-13 核证）：R1 11 行=p4_tests；R2 8 行=
# MIDSTREAM-DEATH/CRASH-MIDSTREAM(r2p1)+CANCEL-STREAM/CANCEL-PERMWAIT/
# EXPIRY-RACE/CLOCK-SKEW(r2p4)+EPOCH-INFLIGHT(api kernel_seam_tests)+
# EXPORTER-LAG(r2p5)。模块级三连绿蕴涵矩阵行三连绿（超集跑法——
# 行→测试映射在测试注释内）。AGENT-SERIAL/GOV-PARALLEL/FLIPFLOP 是
# 反向义务行非 crash 矩阵行，不在本闸。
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
