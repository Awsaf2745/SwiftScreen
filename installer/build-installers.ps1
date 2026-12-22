# Builds both apps and their installers into dist\.
#   powershell -File installer\build-installers.ps1 [-Thumbprint <code signing certificate>]
param([string]$Thumbprint, [string]$MakeNsis)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$version = [regex]::Match((Get-Content "$root\Cargo.toml" -Raw), '(?m)^version = "([\d.]+)"').Groups[1].Value
if (-not $MakeNsis) {
    $MakeNsis = @("${env:ProgramFiles(x86)}\NSIS\makensis.exe", "$env:LOCALAPPDATA\tauri\NSIS\Bin\makensis.exe") | Where-Object { Test-Path $_ } | Select-Object -First 1
}
if (-not $MakeNsis) { throw 'NSIS not found. Install it from https://nsis.sourceforge.io or pass -MakeNsis.' }

function Sign([string[]]$files) {
    if (-not $Thumbprint) { return }
    $tool = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\signtool.exe" | Sort-Object FullName | Select-Object -Last 1
    & $tool.FullName sign /sha1 $Thumbprint /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 $files
    if ($LASTEXITCODE) { throw 'Signing failed.' }
}

Push-Location $root
try {
    cargo build --release --bins
    if ($LASTEXITCODE) { throw 'Build failed.' }
    New-Item -ItemType Directory -Force dist | Out-Null
    Sign "$root\target\release\swiftscreen-host.exe", "$root\target\release\swiftscreen-client.exe"
    $apps = @(
        @{ kind = 'host'; name = 'SwiftScreen Host'; intro = 'Install this on the PC whose desktop you want to extend. The other one, which becomes the extra screen, needs SwiftScreen Client instead.$\r$\n$\r$\nIf it is missing, the free Virtual Display Driver by Parsec is downloaded and installed too. Windows asks for your permission for that.' },
        @{ kind = 'client'; name = 'SwiftScreen Client'; intro = 'Install this on the laptop or PC that will be the extra screen.$\r$\n$\r$\nThe PC whose desktop you want to extend needs SwiftScreen Host instead.' }
    )
    foreach ($a in $apps) {
        $out = "$root\dist\$($a.name -replace ' ', '-')-Setup-$version.exe"
        & $MakeNsis /V2 /INPUTCHARSET UTF8 "/DROOT=$root" "/DVERSION=$version" "/DKIND=$($a.kind)" "/DNAME=$($a.name)" "/DINTRO=$($a.intro)" "/DOUT=$out" installer\swiftscreen.nsi
        if ($LASTEXITCODE) { throw 'Installer build failed.' }
        Sign $out
        Copy-Item "target\release\swiftscreen-$($a.kind).exe" dist\ -Force
    }
    Get-ChildItem dist\*.exe | ForEach-Object { "$((Get-FileHash $_).Hash.ToLower())  $($_.Name)" } | Set-Content dist\SHA256SUMS.txt -Encoding ascii
} finally { Pop-Location }
