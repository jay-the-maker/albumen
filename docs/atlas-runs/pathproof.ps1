
$ErrorActionPreference='Stop'
$d='C:\Users\j\Downloads\bot-offload\atlas-run'
function ctr { (ssh atlas-wifi 'echo $(cat /sys/class/net/eno1/statistics/rx_bytes) $(cat /sys/class/net/wlx90de8032be9f/statistics/rx_bytes)') -split ' ' | ForEach-Object { [int64]$_ } }
$stamp=Get-Date -Format yyyyMMddTHHmmss
$src="$d\pathproof-src.bin"
if(-not (Test-Path $src)){ $fs=[IO.File]::Create($src); $rnd=New-Object byte[] 1048576; (New-Object Random 42).NextBytes($rnd); 1..300 | ForEach-Object { $fs.Write($rnd,0,$rnd.Length) }; $fs.Close() }
$size=(Get-Item $src).Length
$dest="Z:\readiness-pathproof-$stamp"
New-Item -ItemType Directory $dest | Out-Null
$i0=ctr; $t0=Get-Date
Copy-Item $src "$dest\pathproof.bin"
$t1=Get-Date; $i1=ctr
$secs=($t1-$t0).TotalSeconds
"start $($t0.ToString('s')) secs=$([math]::Round($secs,1)) bytes=$size MiBps=$([math]::Round($size/1MB/$secs,2))"
"eno1_rx_delta=$($i1[0]-$i0[0]) wifi_rx_delta=$($i1[1]-$i0[1])"
"dest_size=$((Get-Item "$dest\pathproof.bin").Length)"
"dest=$dest"

