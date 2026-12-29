# Build the installer that other people download:
# ui\src-tauri\target\release\bundle\nsis\DJ_<version>_x64-setup.exe
#
# GitHub runs this for a version tag, see .github/workflows/release.yml. It
# installs for one user, without admin rights, and asks Windows for WebView2
# when that is missing. To play on this computer, build-app.ps1 is enough.

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$ui = Join-Path $root "ui"
$bundle = Join-Path $ui "src-tauri\bundle"
$pnpm = "npx --yes pnpm@10.26.2"

function Invoke-Step([string] $Name, [string] $Directory, [string] $Command) {
    Write-Host $Name
    Push-Location $Directory
    try {
        Invoke-Expression $Command
        if ($LASTEXITCODE -ne 0) { throw "$Name failed." }
    } finally {
        Pop-Location
    }
}

Invoke-Step "building the host" $root "cargo build --release --locked -p dj-host"
if (-not (Test-Path (Join-Path $ui "node_modules"))) {
    Invoke-Step "installing window dependencies" $ui "$pnpm install --frozen-lockfile"
}

# Tauri wants the platform in the name of a program it takes along, and leaves
# it out again in the installed app.
New-Item -ItemType Directory -Force $bundle | Out-Null
Copy-Item (Join-Path $root "target\release\dj-host.exe") (Join-Path $bundle "dj-host-x86_64-pc-windows-msvc.exe") -Force
Invoke-Step "gathering the licences" $root "node scripts/licences.mjs ui/src-tauri/bundle/licences.txt"

Invoke-Step "building the installer" $ui "$pnpm exec tauri build --config ../scripts/tauri-installer.json"
Get-ChildItem (Join-Path $ui "src-tauri\target\release\bundle\nsis\*-setup.exe") | ForEach-Object {
    Write-Host ("{0} ({1:N1} MB)" -f $_.FullName, ($_.Length / 1MB))
}
