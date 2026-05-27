Param(
    [string]$PythonExe = "python",
    [switch]$ForceCpu,
    [switch]$SkipTorch
)

$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$VenvDir = Join-Path $ScriptDir ".venv-sam3"
$Requirements = Join-Path $ScriptDir "requirements.txt"
$VenvPython = Join-Path $VenvDir "Scripts\python.exe"

Write-Host "[SAM3] Root: $ScriptDir"

if (!(Test-Path $VenvPython)) {
    Write-Host "[SAM3] Creating virtual environment..."
    & $PythonExe -m venv $VenvDir
}

Write-Host "[SAM3] Upgrading pip/setuptools/wheel..."
& $VenvPython -m pip install --upgrade pip setuptools wheel

if (-not $SkipTorch) {
    if ($ForceCpu) {
        Write-Host "[SAM3] Installing CPU PyTorch wheels..."
        & $VenvPython -m pip install --upgrade torch torchvision --index-url https://download.pytorch.org/whl/cpu
    }
    else {
        Write-Host "[SAM3] Installing CUDA 12.8 PyTorch wheels..."
        & $VenvPython -m pip install --upgrade torch torchvision --index-url https://download.pytorch.org/whl/cu128
    }
}

Write-Host "[SAM3] Installing project requirements..."
& $VenvPython -m pip install -r $Requirements

Write-Host "[SAM3] Done."
Write-Host "[SAM3] Python: $VenvPython"
Write-Host "[SAM3] Next step: run '$VenvPython -m huggingface_hub login' to access gated checkpoints if needed."
