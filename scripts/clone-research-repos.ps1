# Shallow-clone Mixxx and openDJ into vendor/ for local study.
# These trees are gitignored. Do not copy their source into this repo.
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$vendor = Join-Path $root "vendor"
New-Item -ItemType Directory -Force -Path $vendor | Out-Null

function Clone-IfMissing($url, $dest) {
    if (Test-Path (Join-Path $dest ".git")) {
        Write-Host "already present: $dest"
        return
    }
    git clone --depth 1 $url $dest
}

Clone-IfMissing "https://github.com/mixxxdj/mixxx.git" (Join-Path $vendor "mixxx")
Clone-IfMissing "https://github.com/openwave-studio/opendj.git" (Join-Path $vendor "opendj")
