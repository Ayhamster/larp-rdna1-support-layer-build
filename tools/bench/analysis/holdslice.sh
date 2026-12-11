#!/bin/bash
# holdslice.sh RUN: split a spots-route run's log (from bench.db) into one log per hold, by the route's
# "spots: holding" / "hold done" lines, ANSI colours stripped: /tmp/holds-RUN/<spot>.log, all.log, marks.
# Every per-spot script in this folder reads /tmp/holds-RUN. Run on makwa.
set -e
cd ~/git/larp
run=$1
l=$(sqlite3 work/bench/bench.db "select path from artifacts where run_id=$run and kind='log'")
mkdir -p /tmp/holds-$run
sed 's/\x1b\[[0-9;]*m//g' "$l" > /tmp/holds-$run/all.log
grep -E "spots: holding |hold done" /tmp/holds-$run/all.log | awk '{print $1, ($0 ~ /holding/ ? "start" : "end"), $0}' | sed -E 's/^(\S+) (\S+) .*(holding ([a-z]+)|spot="([a-z]+)").*/\1 \2 \4\5/' > /tmp/holds-$run/marks
while read t kind spot; do
  if [ $kind = start ]; then s=$t; else awk -v s="$s" -v e="$t" '$1>=s && $1<=e' /tmp/holds-$run/all.log > /tmp/holds-$run/$spot.log; echo "$spot $s .. $t $(grep -c "card's time by what ran" /tmp/holds-$run/$spot.log) windows"; fi
done < /tmp/holds-$run/marks
