#!/bin/bash
# 6b on the Mac mini: network drop (client-side forced unmount) mid big file, remount, resume, verify. Needs SMBUSER and SMBPW in the env for the remount.
R=$HOME/albumen/runs/atlas-check; EXE=$R/target/release/albumen; MNT=$R/mnt
STAMP=$(date +%Y%m%dT%H%M%S); SRC=$R/src6c; OUT=$R/out-drop-$STAMP; DATA=$R/data-drop-$STAMP
DEST=$MNT/readiness-mac-drop-$STAMP
mkdir -p $OUT
[ -d $SRC ] || python3 $R/gen_src.py $SRC 4 1500000000 >/dev/null
python3 $R/tool.py snap $SRC $OUT/snap-before.tsv
mount | grep -q " on $MNT " || $R/mount.sh >/dev/null 2>&1
echo "== drop (Mac mini -> //10.0.0.107/albumen over Wi-Fi) dest $DEST start $(date +%T)"
T0=$(date +%s)
$EXE archive --source $SRC --dest $DEST --data-dir $DATA --reserve 0 > $OUT/run1.out 2> $OUT/run1.err &
PID=$!
TRIG=0
while kill -0 $PID 2>/dev/null && [ $(( $(date +%s) - T0 )) -lt 900 ]; do
  if [ -n "$(find $DEST -name '*big*albumen-partial*' 2>/dev/null | head -1)" ]; then TRIG=1; break; fi
  sleep 0.5
done
[ $TRIG = 1 ] || { echo "FAIL: copy ended or timed out before the big file started"; kill $PID 2>/dev/null; exit 5; }
sleep 8
echo "trigger at $(( $(date +%s) - T0 )) s (8 s into the big file)"
umount -f $MNT 2>&1 | head -2
echo "dropped the SMB mount on the client at $(( $(date +%s) - T0 )) s"
T1=$(date +%s)
for i in $(seq 1 180); do kill -0 $PID 2>/dev/null || break; sleep 1; done
if kill -0 $PID 2>/dev/null; then echo "albumen still running 180 s after the drop: killing pid $PID"; kill -9 $PID; wait $PID 2>/dev/null; RC=killed; else wait $PID; RC=$?; fi
echo "albumen exit after drop: $RC after $(( $(date +%s) - T1 )) s"
tail -n 2 $OUT/run1.err
$R/mount.sh | tail -1
echo "files on the share after the interruption: $(find $DEST -type f | wc -l | tr -d ' ')"
python3 $R/tool.py partials $DEST
T2=$(date +%s)
$EXE archive --source $SRC --dest $DEST --data-dir $DATA --resume --reserve 0 > $OUT/run2.out 2> $OUT/run2.err; echo "resume exit: $?  resume took $(( $(date +%s) - T2 )) s"
grep -E '^(seen|copied|stored|duplicates|mismatches):' $OUT/run2.out
$EXE archive --source $SRC --dest $DEST --data-dir $DATA --resume --reserve 0 > $OUT/run3.out 2> $OUT/run3.err; echo "second resume exit: $?"
grep -E '^(copied|stored|mismatches):' $OUT/run3.out
python3 $R/tool.py partials $DEST
python3 $R/tool.py verify $DEST; echo "verify exit: $?"
python3 $R/tool.py snap $SRC $OUT/snap-after.tsv
cmp -s $OUT/snap-before.tsv $OUT/snap-after.tsv && echo "source unchanged (hash, size, mtime_ns identical)" || echo "SOURCE CHANGED"
echo "total wall $(( $(date +%s) - T0 )) s ; dest $DEST ; finished $(date +%T)"
