# Install the built installer, install it again while the host runs, and
# uninstall it. GitHub runs this on a computer of its own. It changes the DJ
# app of the user who runs it, so do not run it where you play.

$ErrorActionPreference = "Stop"
if (-not $env:CI) { throw "This is for GitHub's computers. It would replace and then remove your own DJ app." }

$root = Split-Path -Parent $PSScriptRoot
$setup = Get-Item (Join-Path $root "ui\src-tauri\target\release\bundle\nsis\*-setup.exe")
$folder = Join-Path $env:LOCALAPPDATA "DJ"
$dj = Join-Path $folder "dj-host.exe"

function Invoke-Setup([string] $File, [string[]] $Arguments) {
    $run = Start-Process $File -ArgumentList $Arguments -Wait -PassThru
    if ($run.ExitCode -ne 0) { throw "$File $Arguments ended with $($run.ExitCode)." }
}

Write-Host "install"
Invoke-Setup $setup "/S"
foreach ($file in "DJ.exe", "dj-host.exe", "licences.txt") {
    if (-not (Test-Path (Join-Path $folder $file))) { throw "$file is not installed." }
}

Write-Host "start the host"
$running = Start-Process $dj -ArgumentList "screen", "--app", "--no-midi" -WindowStyle Hidden -PassThru
$deadline = (Get-Date).AddSeconds(30)
while ($true) {
    try {
        Invoke-RestMethod http://127.0.0.1:47321/api/tracks | Out-Null
        break
    } catch {
        if ($running.HasExited) { throw "The host stopped with $($running.ExitCode)." }
        if ((Get-Date) -gt $deadline) { throw "The host does not answer." }
        Start-Sleep -Milliseconds 300
    }
}

Write-Host "install again while it runs"
Remove-Item (Join-Path $folder "licences.txt")
Invoke-Setup $setup "/S"
if (-not $running.WaitForExit(5000)) { throw "The installer left the old host running." }
if (-not (Test-Path (Join-Path $folder "licences.txt"))) { throw "The second install did nothing." }

Write-Host "uninstall"
Invoke-Setup (Join-Path $folder "uninstall.exe") "/S", "_?=$folder"
if (Test-Path $dj) { throw "The host is still there." }
$library = Join-Path $env:USERPROFILE "Music\DJ Library\dj-library.sqlite"
if (-not (Test-Path $library)) { throw "The uninstall took the library." }
Write-Host "all good"
