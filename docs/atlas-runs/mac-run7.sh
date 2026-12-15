#!/bin/bash
# 7b on the Mac mini: synthetic stream of $1 (default 50G) to the Atlas share over Wi-Fi. Writes $OUT/rate.out/.err and a .done file.
R=$HOME/albumen/runs/atlas-check; EXE=$R/target/release/albumen; MNT=$R/mnt
SIZE=${1:-50G}
STAMP=$(date +%Y%m%dT%H%M%S); OUT=$R/out-7-$STAMP; DATA=$R/data7-$STAMP; SMALL=$R/small7
DEST=$MNT/readiness-mac-throughput-$STAMP
mkdir -p $OUT $SMALL; for i in 1 2 3 4 5 6 7 8; do printf "synthetic-$i" > $SMALL/2020-02-0$i-file.jpg; done
mount | grep -q " on $MNT " || { echo "share not mounted"; exit 4; }
echo "$OUT" > $R/last-run7
echo "== 7b $SIZE to $DEST start $(date +%FT%T)"; T0=$(date +%s)
$EXE archive --source $SMALL --dest $DEST --data-dir $DATA --synthetic-size $SIZE --eta-for 1T --reserve 0 > $OUT/rate.out 2> $OUT/rate.err
RC=$?; T1=$(date +%s)
echo "rate exit: $RC ; wall $(( T1 - T0 )) s ; finished $(date +%FT%T)" | tee $OUT/done
grep -E '^(seen|copied|stored|unique bytes|mismatches|summary):|^throughput: |^eta:' $OUT/rate.out | tee -a $OUT/done
tail -n 3 $OUT/rate.err | tee -a $OUT/done
python3 $R/tool.py partials $DEST | tee -a $OUT/done
find $DEST -type f -exec ls -l {} \; | awk '{print $5, $9}' | tee -a $OUT/done
