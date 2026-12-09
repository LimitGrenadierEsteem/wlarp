param(
    [ValidateSet('0.2.5','0.2.6','0.2.7','0.2.8','0.2.9','0.2.10','0.2.11','0.2.12','0.2.13','0.3.0','0.3.1','0.3.2','0.3.3')][string]$Version='0.3.3',
    [ValidateSet('all','used')][string]$Scope='all',
    [ValidateSet('Benchmark','Capture')][string]$Mode='Capture',
    [switch]$AsyncWriter,
    [switch]$AdaptiveWorkers,
    [switch]$TranslationPrefetch,
    [switch]$EarlyBlobAdmission,
    [switch]$LocalReleaseBinary,
    [switch]$PersistentRootSignatures,
    [switch]$PersistentBindingMetadata,
    [ValidateSet('Default','On','Off')][string]$ReflexSleep='Default'
)
$ErrorActionPreference='Stop'
$w=(Resolve-Path "$PSScriptRoot\..").Path
$g=(Resolve-Path "$PSScriptRoot\..\..\..").Path
if(Get-Process -Name larp,game_scarlett_master -ErrorAction SilentlyContinue){throw 'Close the existing game normally first'}
$repo="$w\..\sunwardWeb\Repository\Engines\wlarp"
$AssetVersion=$Version
if($LocalReleaseBinary -and !(Test-Path -LiteralPath "$repo\$Version\metadata.json")) {
    $AssetVersion='0.2.7'
}
$meta=Get-Content -LiteralPath "$repo\$AssetVersion\metadata.json" -Raw | ConvertFrom-Json
$pkg=@($meta.packages)
if($meta.version -ne $AssetVersion -or $pkg.Count -ne 1){throw 'Unexpected engine metadata'}
$expected="wlarp-$AssetVersion-windows-nvidia-full.zip"
if($pkg[0].file -ne $expected){throw 'Unexpected archive name'}
$zip="$repo\$AssetVersion\$expected"
if((Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant() -ne $pkg[0].sha256){throw 'Archive hash mismatch'}
$stage="$w\target\v129-capture\$Version-$([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory -Path $stage -Force | Out-Null
Expand-Archive -LiteralPath $zip -DestinationPath $stage
$e=(Resolve-Path "$stage\Larp").Path
$exe="$e\bin\larp.exe"
if($LocalReleaseBinary){
    $local=(Resolve-Path "$w\target\release\larp.exe").Path
    if((& $local --version | Out-String).Trim() -ne "larp $Version"){throw 'Local release version mismatch'}
    Copy-Item -LiteralPath $local -Destination $exe -Force
}
if($EarlyBlobAdmission -and !$LocalReleaseBinary){throw 'Early blob admission requires the V13.2 local release binary; published package may predate it'}
if((& $exe --version | Out-String).Trim() -ne "larp $Version"){throw 'Executable version mismatch'}
if(!(Test-Path -LiteralPath "$g\game_scarlett_master.exe")){throw 'Missing game executable'}
if(Get-Process -Name larp,game_scarlett_master -ErrorAction SilentlyContinue){throw 'Game started during staging'}
# Reuse the same persistent cache and game data as the last launcher run.
# Do not erase caches, force shader-opt switches, or modify global GPU settings.
$cfg=@{LARP_GAME_DIR=$g;LARP_CACHE_DIR="$g\cache\larp";LARP_DATA_DIR="$g\data";LARP_DLSS_PATH="$e\bin\dlss";LARP_FSR_PATH="$e\bin\fsr";LARP_SHADER_REPLACE="$e\bin\shader-replace";LARP_FRAME_RATE='30';LARP_DS_TRIGGERS='1';LARP_PROMPTS='auto';LARP_SCRIPT_HOOK='0';LARP_TRAINER='0';LARP_MFG_UNLOCKER='0';LARP_D3D12_DRED='1';LARP_PRELOAD_SCOPE=$Scope;LARP_ASYNC_SHADER_CACHE=[string][int]$AsyncWriter.IsPresent;LARP_ADAPTIVE_PRELOAD=[string][int]$AdaptiveWorkers.IsPresent;LARP_TRANSLATION_PREFETCH=[string][int]$TranslationPrefetch.IsPresent;LARP_CARD_TIMES=[string][int]($Mode -eq 'Capture')}
$cfg.LARP_PERSISTENT_BINDING_METADATA=[string][int]$PersistentBindingMetadata.IsPresent
$cfg.LARP_PERSISTENT_ROOT_SIGNATURES=[string][int]$PersistentRootSignatures.IsPresent
$cfg.LARP_EARLY_BLOB_ADMISSION=[string][int]$EarlyBlobAdmission.IsPresent
if($ReflexSleep -ne 'Default'){$cfg.LARP_REFLEX_SLEEP=[string][int]($ReflexSleep -eq 'On')}
$saved=@{}
Get-ChildItem Env: | Where-Object Name -Like 'LARP_*' | ForEach-Object {$saved[$_.Name]=$_.Value;Remove-Item "Env:$($_.Name)"}
try {
    foreach($k in $cfg.Keys){Set-Item "Env:$k" $cfg[$k]}
    $t=Get-Date -Format 'yyyyMMdd-HHmmss-fff'
    $p="$g\logs\wlarp-v129-$Version-$Mode-$Scope-$t"
    New-Item -ItemType Directory -Path "$g\logs" -Force | Out-Null
    $a=@('run',('"'+"$g\game_scarlett_master.exe"+'"'),'--execute','--console','series-s','--stream-budget','2500')
    $m=@{version=$Version;mode=$Mode;scope=$Scope;asset_version=$AssetVersion;archive_sha256=$pkg[0].sha256;local_release_binary=$LocalReleaseBinary.IsPresent;exe_sha256=(Get-FileHash -LiteralPath $exe).Hash;args=$a;environment=$cfg;started=(Get-Date).ToString('o')}
    $m | ConvertTo-Json -Depth 5 | Set-Content "$p.json" -Encoding UTF8
    Write-Host "Capture: $p"
    $proc=Start-Process -FilePath $exe -WorkingDirectory $e -ArgumentList $a -RedirectStandardOutput "$p.stdout.log" -RedirectStandardError "$p.stderr.log" -PassThru
    $m.pid=$proc.Id
    $m | ConvertTo-Json -Depth 5 | Set-Content "$p.json" -Encoding UTF8
    $proc.WaitForExit()
    $m.exit_code=$proc.ExitCode
    $m.finished=(Get-Date).ToString('o')
    $m | ConvertTo-Json -Depth 5 | Set-Content "$p.json" -Encoding UTF8
    Write-Host "Exit: $($m.exit_code)"
} finally {
    Get-ChildItem Env: | Where-Object Name -Like 'LARP_*' | ForEach-Object {Remove-Item "Env:$($_.Name)"}
    foreach($k in $saved.Keys){Set-Item "Env:$k" $saved[$k]}
}
