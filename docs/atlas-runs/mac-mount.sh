#!/bin/bash
# mounts //$SMBUSER@10.0.0.107/albumen at ~/albumen/runs/atlas-check/mnt; password from $SMBPW (never printed)
MNT=$HOME/albumen/runs/atlas-check/mnt
mount | grep -q " on $MNT " && { echo already-mounted; exit 0; }
export MNT
expect <<'XEOF'
set timeout 60
spawn mount_smbfs -o nobrowse //$env(SMBUSER)@10.0.0.107/albumen $env(MNT)
expect {
  -nocase "password" { send "$env(SMBPW)\r"; exp_continue }
  eof
}
catch wait result
exit [lindex $result 3]
XEOF
mount | grep " on $MNT " | sed -e 's#//[^@]*@#//USER@#'
