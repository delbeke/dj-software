# Builds experiments/.venv on Python 3.13. librosa's beat tracker uses Numba,
# whose compiled code crashes on 3.14, so the venv stays on 3.13 until Numba
# catches up.
$ErrorActionPreference = "Stop"
$venv = Join-Path $PSScriptRoot ".venv"
if (Test-Path $venv) {
    Remove-Item -Recurse -Force $venv
}
py -V:3.13 -m venv $venv
& (Join-Path $venv "Scripts\python.exe") -m pip install --quiet --upgrade pip
& (Join-Path $venv "Scripts\python.exe") -m pip install --quiet librosa mir_eval soundfile numpy
& (Join-Path $venv "Scripts\python.exe") -c "import sys, librosa, mir_eval; print(sys.version.split()[0], 'librosa', librosa.__version__, 'mir_eval', mir_eval.__version__)"
