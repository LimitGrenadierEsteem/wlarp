param(
    [ValidateSet('0.1.9','0.2.0')][string]$Version='0.2.0',
    [ValidateSet('Capture','Benchmark')][string]$Mode='Benchmark',
    [ValidateSet('127','255','511')][string]$ShaderOpt='127',
    [switch]$ShaderIR,[switch]$Avx512,[switch]$PortableHeap,
    [ValidateSet("direct","stick")][string]$MouseCamera="stick",
    [switch]$DisableScriptHook
)
$ErrorActionPreference='Stop'
$g=(Resolve-Path "$PSScriptRoot\..\..\..").Path
$w=(Resolve-Path "$PSScriptRoot\..").Path
if(Get-Process -Name larp,game_scarlett_master -ErrorAction SilentlyContinue){throw 'Game already running; close it normally before acceptance'}
if($ShaderIR -and $Mode -eq 'Benchmark'){throw 'Disable IR profiling for benchmark'}
$hashes=@{
    '0.1.9'=@('b3bd576c2ed386d8a9b0ed2e909f385762c1b8ca4cbc51385b92f0feef59c4ed','2decfa25ad42a69f7482a76f5296781c0ecc0192a95bd60f7a451a9b681d7b87')
    '0.2.0'=@('2642024d1a75535bc427fdf0038c782f0223428e847da536d4cfec90075a7503','7efe603e61b7b3cf515d3290ff9156f5d828be120d0fae61a134fe32ffafc943')
}
$zip="$w\..\sunwardWeb\Repository\Engines\wlarp\$Version\wlarp-$Version-windows-nvidia-full.zip"
if((Get-FileHash -LiteralPath $zip).Hash.ToLowerInvariant() -ne $hashes[$Version][0]){throw 'Archive hash mismatch'}
# Each run starts from the original full archive, not a developer EXE.
# Keep stage directory independent of installed engine versions.
$stage="$w\target\v11-acceptance\$Version-$([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory -Path $stage -Force | Out-Null
Expand-Archive -LiteralPath $zip -DestinationPath $stage
$e=(Resolve-Path "$stage\Larp").Path
$exe="$e\bin\larp.exe"
if((Get-FileHash -LiteralPath $exe).Hash.ToLowerInvariant() -ne $hashes[$Version][1]){throw 'EXE hash mismatch'}
if(!(Test-Path -LiteralPath "$g\game_scarlett_master.exe")){throw 'Missing game executable'}
$cache="$w\target\v11-acceptance\cache-$Version-opt$ShaderOpt-portable$([int]$PortableHeap.IsPresent)-avx$([int]$Avx512.IsPresent)"
New-Item -ItemType Directory -Path $cache -Force | Out-Null
if(Get-Process -Name larp,game_scarlett_master -ErrorAction SilentlyContinue){throw 'Game started while staging; no second session'}
if($ShaderIR -and $Mode -eq 'Benchmark'){throw 'Disable IR profiling for benchmark'}
$saved=@{}
Get-ChildItem Env: | Where-Object Name -Like 'LARP_*' | ForEach-Object {$saved[$_.Name]=$_.Value;Remove-Item "Env:$($_.Name)"}
try {
$cfg=@{LARP_GAME_DIR=$g;LARP_CACHE_DIR=$cache;LARP_DATA_DIR="$g\data";LARP_DLSS_PATH="$e\bin\dlss";LARP_FSR_PATH="$e\bin\fsr";LARP_SHADER_REPLACE="$e\bin\shader-replace";LARP_FRAME_RATE='60';LARP_RESOLUTION='1080p';LARP_CONTROLS='mnk';LARP_MOUSE_CAMERA=$MouseCamera;LARP_VEHICLE_AUTO_CENTER='auto';LARP_FRAME_GENERATION='off';LARP_DS_TRIGGERS='0';LARP_PROMPTS='keys';LARP_SCRIPT_HOOK=[string][int](!$DisableScriptHook.IsPresent);LARP_D3D12_DRED='1';LARP_TRAINER='0';LARP_MFG_UNLOCKER='0';LARP_SHADER_OPT=$ShaderOpt;LARP_AVX512_DIFF=[string][int]$Avx512.IsPresent;LARP_PORTABLE_VIEW_HEAP=[string][int]$PortableHeap.IsPresent;LARP_CARD_TIMES=[string][int]($Mode -eq 'Capture');LARP_DESCRIPTOR_CAPACITY=[string][int]($Mode -eq 'Capture');LARP_SHADER_COUNTS=[string][int]$ShaderIR.IsPresent;LARP_SHADER_LIVENESS=[string][int]$ShaderIR.IsPresent}
foreach($k in $cfg.Keys){Set-Item "Env:$k" $cfg[$k]}
$t=Get-Date -Format 'yyyyMMdd-HHmmss-fff'
$p="$g\logs\wlarp-v11-$Version-$Mode-opt$ShaderOpt-$t"
$a=@('run',('"'+"$g\game_scarlett_master.exe"+'"'),'--execute','--console','series-s','--stream-budget','3977','--card-budget','6144')
$m=@{version=$Version;mode=$Mode;archive_sha256=$hashes[$Version][0];stage=$stage;cache=$cache;sha256=(Get-FileHash $exe).Hash;args=$a;environment=$cfg;started=(Get-Date).ToString('o')}
$m | ConvertTo-Json -Depth 5 | Set-Content "$p.json" -Encoding UTF8
Write-Host "Capture: $p"
$proc=Start-Process -FilePath $exe -WorkingDirectory $e -ArgumentList $a -RedirectStandardOutput "$p.stdout.log" -RedirectStandardError "$p.stderr.log" -PassThru
$m.pid=$proc.Id
$m | ConvertTo-Json -Depth 5 | Set-Content "$p.json" -Encoding UTF8
$proc.WaitForExit()
$m.exit_code=$proc.ExitCode
$m.finished=(Get-Date).ToString('o')
$m | ConvertTo-Json -Depth 5 | Set-Content "$p.json" -Encoding UTF8
} finally {
Get-ChildItem Env: | Where-Object Name -Like 'LARP_*' | ForEach-Object {Remove-Item "Env:$($_.Name)"}
foreach($k in $saved.Keys){Set-Item "Env:$k" $saved[$k]}
}
