# Build the app to play with: app\DJ.exe, and the host beside it.
#
# DJ.exe starts the host without a console and stops it when the window
# closes. There is no Vite and no console, so for work on the code use
# start-app.ps1. The catalogue and the settings are in "DJ Library" in your
# music folder, the same for both.

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$ui = Join-Path $root "ui"
$app = Join-Path $root "app"

if (Get-Process -Name "DJ", "dj-host" -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$app\*" }) {
    throw "The app is running. Close it first."
}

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

Invoke-Step "building the host" $root "cargo build --release -p dj-host"
if (-not (Test-Path (Join-Path $ui "node_modules"))) {
    Invoke-Step "installing window dependencies" $ui "npx --yes pnpm@10.26.2 install"
}
Invoke-Step "building the window" $ui "npx --yes pnpm@10.26.2 exec tauri build --no-bundle"

New-Item -ItemType Directory -Force $app | Out-Null
Copy-Item (Join-Path $root "target\release\dj-host.exe") (Join-Path $app "dj-host.exe") -Force
Copy-Item (Join-Path $ui "src-tauri\target\release\dj-screen.exe") (Join-Path $app "DJ.exe") -Force
# The app starts in its own folder, so it does not see a catalogue in this one.
# Any command of the host, started here, copies it to the fixed folder.
$fixed = Join-Path $env:USERPROFILE "Music\DJ Library\dj-library.sqlite"
if ((Test-Path (Join-Path $root "dj-library.sqlite")) -and -not (Test-Path $fixed)) {
    Invoke-Step "copying the catalogue to $fixed" $root "& '$app\dj-host.exe' library list | Out-Null"
}

Write-Host "Start it with $app\DJ.exe"
