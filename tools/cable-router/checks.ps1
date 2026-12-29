param([ValidateSet("unit","package","release","workspace","all")][string]$Scope="all")
$ErrorActionPreference="Stop"
$env:CARGO_NET_OFFLINE="true"
Write-Output "Host $env:COMPUTERNAME, target $env:CARGO_TARGET_DIR"
if (!(Test-Path $env:CARGO_TARGET_DIR -IsValid) -or !$env:CARGO_TARGET_DIR) {throw "Set CARGO_TARGET_DIR first"}
if ($Scope -ne "workspace") {
    $options=@("test","--offline","--locked","--manifest-path","tools/cable-router/Cargo.toml")
    if ($Scope -eq "unit") { $options+="--lib" }
    if ($Scope -eq "release") { $options+="--release" }
    cargo @options
    if ($LASTEXITCODE) {exit $LASTEXITCODE}
}
if ($Scope -in @("workspace","all")) {
    cargo test --offline --locked -p reze-script -p reze-daemon -p reze-geom --quiet
    if ($LASTEXITCODE) {exit $LASTEXITCODE}
}
