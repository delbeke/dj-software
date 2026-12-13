# Start the catalogue host and the desktop window.
#
# The host is `dj-host screen`: sound card, catalogue, and decks at
# http://127.0.0.1:47321. The window is the Tauri app in ui/. It loads the
# Vite dev server at http://127.0.0.1:47322.
#
# Tauri's beforeDevCommand in ui/src-tauri/tauri.conf.json runs with that
# folder as the working directory, so it never leaves Vite running and the
# window waits forever. This script starts Vite from ui/ and launches Tauri
# with scripts/tauri-dev.json, which clears beforeDevCommand. The override is
# a file because a JSON string on the powershell command line loses its quotes.
#
# Each part opens its own window. Ctrl+C in that window stops that part.
# A part that is already running is left alone.

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$ui = Join-Path $root "ui"
$pnpm = "npx --yes pnpm@10.26.2"
$tauriConfig = Join-Path $PSScriptRoot "tauri-dev.json"

function Test-Listening([int] $Port) {
    $client = New-Object System.Net.Sockets.TcpClient
    try {
        $wait = $client.BeginConnect("127.0.0.1", $Port, $null, $null)
        if (-not $wait.AsyncWaitHandle.WaitOne(400)) {
            return $false
        }
        try {
            $client.EndConnect($wait)
        } catch {
            return $false
        }
        return $client.Connected
    } catch {
        return $false
    } finally {
        $client.Close()
    }
}

function Wait-Listening([int] $Port, [int] $TimeoutSec, [string] $Name) {
    $deadline = (Get-Date).AddSeconds($TimeoutSec)
    while ((Get-Date) -lt $deadline) {
        if (Test-Listening $Port) {
            return
        }
        Start-Sleep -Milliseconds 500
    }
    throw "$Name did not accept connections on 127.0.0.1:${Port} within ${TimeoutSec}s. Its window has the log."
}

function Test-Running([string] $Pattern) {
    $found = Get-CimInstance Win32_Process | Where-Object {
        $_.CommandLine -and $_.CommandLine -match $Pattern
    }
    return $null -ne $found
}

function Start-Console([string] $Title, [string] $Directory, [string] $Command) {
    Write-Host "starting $Title"
    Start-Process -FilePath "powershell.exe" -WorkingDirectory $Directory -ArgumentList @(
        "-NoExit",
        "-NoProfile",
        "-Command",
        "`$Host.UI.RawUI.WindowTitle = '$Title'; $Command"
    ) | Out-Null
}

if (Test-Listening 47321) {
    Write-Host "host already listening on http://127.0.0.1:47321"
} elseif (Test-Running "cargo(\.exe)? .*dj-host") {
    Write-Host "host is already starting"
    Wait-Listening 47321 240 "host"
} else {
    Start-Console "DJ host" $root "cargo run -p dj-host -- screen"
    Wait-Listening 47321 240 "host"
}

if (Test-Listening 47322) {
    Write-Host "page server already listening on http://127.0.0.1:47322"
} elseif (Test-Running ([regex]::Escape($ui) + ".*vite")) {
    Write-Host "page server is already starting"
    Wait-Listening 47322 120 "page server"
} else {
    if (-not (Test-Path (Join-Path $ui "node_modules"))) {
        Write-Host "installing window dependencies"
        Push-Location $ui
        try {
            Invoke-Expression "$pnpm install"
        } finally {
            Pop-Location
        }
    }
    Start-Console "DJ page" $ui "$pnpm dev -- --host 127.0.0.1 --port 47322"
    Wait-Listening 47322 120 "page server"
}

$window = Get-Process -Name "dj-screen" -ErrorAction SilentlyContinue
if ($window) {
    Write-Host "window already open"
} elseif (Test-Running "tauri(\.js)?\W+dev") {
    Write-Host "window is already starting"
} else {
    Start-Console "DJ window" $ui "$pnpm exec tauri dev --config `"$tauriConfig`""
    $deadline = (Get-Date).AddSeconds(240)
    while ((Get-Date) -lt $deadline) {
        if (Get-Process -Name "dj-screen" -ErrorAction SilentlyContinue) {
            break
        }
        Start-Sleep -Seconds 1
    }
    if (-not (Get-Process -Name "dj-screen" -ErrorAction SilentlyContinue)) {
        throw "The window did not open within 240s. The DJ window console has the log."
    }
}

Write-Host "host:   http://127.0.0.1:47321"
Write-Host "window: DJ"
