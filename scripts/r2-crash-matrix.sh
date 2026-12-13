#!/usr/bin/env bash
# R2 §10.4 crash/recovery 闸：R1 11 行+R2 8 mandatory 三轮零 flake。
# 跑 kernel::p4_tests+kernel::r2p4_tests 全模块三连（矩阵行的测试承载
# 超集——行→测试映射在测试注释内，模块级三连绿蕴涵矩阵行三连绿）。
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
  && nice -n 15 cargo test -p hexagon-core --lib kernel::r2p4_tests -- --test-threads=2 > "$OUT/r2p4-r$round.log" 2>&1; then
    echo '{"round":'"$round"',"pass":true}' >> "$OUT/results.jsonl"
  else
    echo '{"round":'"$round"',"pass":false}' >> "$OUT/results.jsonl"
    FAIL=1
  fi
done
echo '{"phase":"done","pass":'"$([ $FAIL -eq 0 ] && echo true || echo false)"'}' >> "$OUT/results.jsonl"
[ $FAIL -eq 0 ] && echo "CRASH MATRIX 3/3 PASS" || echo "CRASH MATRIX FLAKE/FAIL — see $OUT"
