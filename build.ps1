param(
    [string]$OutPath = ""
)

$ErrorActionPreference = "Stop"
$projDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"

if (-not $OutPath) {
    $OutPath = Join-Path $projDir "dist\MouseMomentum.exe"
}

$outDir = Split-Path -Parent $OutPath
if ($outDir -and -not (Test-Path $outDir)) {
    New-Item -ItemType Directory -Path $outDir -Force | Out-Null
}

Write-Output "Building MouseMomentum v1.0 (Rust release)..."
Push-Location $projDir
try {
    cargo build --release
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}
finally {
    Pop-Location
}

$built = Join-Path $projDir "target\release\MouseMomentum.exe"
if (-not (Test-Path $built)) {
    Write-Error "Build output not found: $built"
    exit 1
}

# Stop running instance matching target path before overwriting
$targetFull = [System.IO.Path]::GetFullPath($OutPath)
Get-Process -Name "MouseMomentum" -ErrorAction SilentlyContinue | ForEach-Object {
    try {
        if ($_.Path -and ([System.IO.Path]::GetFullPath($_.Path) -ieq $targetFull)) {
            Write-Output "Stopping running MouseMomentum instance at $targetFull ..."
            Stop-Process -Id $_.Id -Force
            Start-Sleep -Milliseconds 400
        }
    } catch { }
}

Copy-Item -Path $built -Destination $OutPath -Force
$sz = (Get-Item $OutPath).Length
Write-Output ("Build succeeded: {0} ({1:N0} bytes)" -f $OutPath, $sz)
