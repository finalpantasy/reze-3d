# Run from an example directory that contains the generated assembly GLBs.
param([Parameter(Mandatory)][string]$Router,[Parameter(Mandatory)][string]$Destination)
$ErrorActionPreference = "Stop"
$Router = (Resolve-Path -LiteralPath $Router).Path
if (!(Test-Path -LiteralPath $env:REZE_EXE -PathType Leaf)) {throw "Set REZE_EXE first"}
New-Item -ItemType Directory -Path $Destination -ErrorAction Stop | Out-Null
foreach ($name in 'cabinet','edited','service','baffle','held','blocked') {
    $prior = @()
    if ($name -eq 'edited') { $prior = @("$Destination/cabinet/report.json") }
    & $Router "$name.glb" "$name.json" "$Destination/$name" @prior
    $exit = $LASTEXITCODE
    $report = Get-Content -Raw "$Destination/$name/report.json" | ConvertFrom-Json
    if ($name -eq 'blocked') {
        if (!$exit -or $report.usable -or $report.error -notmatch 'margin' -or (Test-Path "$Destination/$name/harness.glb")) {
            throw "Blocked exit must refuse with a witness"
        }
        continue
    }
    if ($exit -or !$report.usable) { throw "$name refused: $($report.error)" }
    if ($name -eq 'edited' -and @($report.routes | Where-Object retained).Count -ne 2) {throw "Unexpected edited harness drift"}
    & $env:REZE_EXE check "$Destination/$name/harness.glb" --json | Set-Content "$Destination/$name/check.json"
    if ($LASTEXITCODE) {throw "$name check failed"}
    & $env:REZE_EXE info "$Destination/$name/harness.glb" | Set-Content "$Destination/$name/info.json"
    if ($LASTEXITCODE) {throw "$name info failed"}
}
exit 0
