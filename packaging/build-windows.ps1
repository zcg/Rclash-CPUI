param(
    [switch]$DryRun,
    [switch]$Fast,
    [switch]$ZipOnly,
    [switch]$SkipConcord,
    [switch]$RebuildConcord
)

$ErrorActionPreference = "Stop"
$RootDir = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$DistDir = Join-Path $RootDir "dist\windows"
$StageDir = Join-Path $DistDir "Rclash-CPUI"
$ProfileName = if ($Fast) { "release-local" } else { "release" }

function Find-Python {
    $candidates = @(
        @{ Exe = "py"; Args = @("-3") },
        @{ Exe = "python3"; Args = @() },
        @{ Exe = "python"; Args = @() }
    )
    foreach ($c in $candidates) {
        $cmd = Get-Command $c.Exe -ErrorAction SilentlyContinue
        if (-not $cmd) { continue }
        try {
            & $c.Exe @($c.Args + @("--version")) *> $null
            if ($LASTEXITCODE -eq 0) {
                return $c
            }
        } catch {}
    }
    throw "Python 3 not found on PATH (probed 'py -3', 'python3', 'python'). Install Python 3 or set RCLASH_CONCORD_BIN."
}

function Assert-ConcordBuildToolchain {
    if ((Test-Path "C:\Program Files\NASM") -and ($env:PATH -notlike "*C:\Program Files\NASM*")) {
        $env:PATH = "C:\Program Files\NASM;$env:PATH"
    }
    if (-not $env:LIBCLANG_PATH -and (Test-Path "C:\Program Files\LLVM\bin\libclang.dll")) {
        $env:LIBCLANG_PATH = "C:\Program Files\LLVM\bin"
    }

    if (-not (Get-Command "nasm" -ErrorAction SilentlyContinue)) {
        throw "Concord source build requires NASM on PATH (e.g. 'choco install nasm' or 'winget install NASM.NASM')."
    }
    if (-not (Get-Command "cmake" -ErrorAction SilentlyContinue)) {
        throw "Concord source build requires CMake on PATH (install CMake or Visual Studio C++ Build Tools)."
    }
    if (-not $env:LIBCLANG_PATH -or -not (Test-Path (Join-Path $env:LIBCLANG_PATH "libclang.dll"))) {
        throw "Concord source build requires LLVM libclang.dll; set LIBCLANG_PATH (e.g. 'C:\Program Files\LLVM\bin')."
    }
    if (-not (Get-Command "go" -ErrorAction SilentlyContinue)) {
        Write-Warning "Go toolchain not found on PATH; concord-tsnet (Tailscale) will be skipped unless CONCORD_TSNET_REQUIRED=1."
    } elseif (-not (Get-Command "gcc" -ErrorAction SilentlyContinue)) {
        Write-Warning "MinGW gcc.exe not found on PATH; cgo for concord-tsnet will be skipped unless CONCORD_TSNET_REQUIRED=1."
    }
}

Write-Host "[Rclash Windows] Root: $RootDir (profile: $ProfileName)"
if (-not $DryRun) {
    cargo build --offline --locked --profile $ProfileName --manifest-path (Join-Path $RootDir "Cargo.toml") -p rclash-app-cpui -p rclash_script_runner -p rclash_service
    if ($LASTEXITCODE -ne 0) { throw "Cargo build failed" }
}

if (Test-Path $StageDir) { Remove-Item -Recurse -Force $StageDir }
New-Item -ItemType Directory -Force -Path $StageDir | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $StageDir "sidecar") | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $StageDir "geodb") | Out-Null

Copy-Item (Join-Path $RootDir "assets\brand\Anton-OFL.txt") $StageDir
if (-not $DryRun) {
    $BinOutDir = Join-Path $RootDir "target\$ProfileName"
    Copy-Item (Join-Path $BinOutDir "rclash-cpui.exe") (Join-Path $StageDir "rclash-cpui.exe")
    Copy-Item (Join-Path $BinOutDir "rclash_script_runner.exe") (Join-Path $StageDir "rclash_script_runner.exe")
    Copy-Item (Join-Path $BinOutDir "rclash_service.exe") (Join-Path $StageDir "rclash_service.exe")
}

if (-not $DryRun -and -not $SkipConcord) {
    $Py = Find-Python
    $ReleaseCore = Join-Path $RootDir "scripts\release-core.py"
    $NeedSourceBuild = $RebuildConcord.IsPresent
    if (-not $NeedSourceBuild -and -not $env:RCLASH_CONCORD_BIN) {
        & $Py.Exe @($Py.Args + @($ReleaseCore, "--check-prebuilt"))
        if ($LASTEXITCODE -ne 0) {
            $NeedSourceBuild = $true
        }
    }
    if ($NeedSourceBuild) {
        Assert-ConcordBuildToolchain
    }
    $StageArgs = @($ReleaseCore)
    if ($RebuildConcord) { $StageArgs += "--rebuild" }
    $StageArgs += (Join-Path $StageDir "sidecar")
    & $Py.Exe @($Py.Args + $StageArgs)
    if ($LASTEXITCODE -ne 0) { throw "Concord build failed" }
}

$GeoDbDir = $env:RCLASH_GEODB_DIR
if (-not $GeoDbDir -or -not (Test-Path $GeoDbDir)) {
    $GeoDbDir = Join-Path $RootDir "assets\geodb"
}
if ($GeoDbDir -and (Test-Path $GeoDbDir)) {
    foreach ($f in @("Country.mmdb", "geoip.dat", "geosite.dat", "ASN.mmdb")) {
        $src = Join-Path $GeoDbDir $f
        if ((Test-Path $src) -and ((Get-Item $src).Length -gt 0)) {
            Copy-Item $src (Join-Path $StageDir "geodb\$f")
        }
    }
    Write-Host "[Rclash Windows] Bundled GeoDB files from $GeoDbDir"
} else {
    Write-Warning "No GeoDB directory found; set RCLASH_GEODB_DIR or place files in assets/geodb"
}

if (-not $DryRun) {
    $ZipPath = Join-Path $DistDir "Rclash-CPUI-windows-x86_64.zip"
    if (Test-Path $ZipPath) { Remove-Item -Force $ZipPath }
    Compress-Archive -Path "$StageDir\*" -DestinationPath $ZipPath
    $Packages = @($ZipPath)
    if (-not $ZipOnly) {
        # Prefer the real compiler in Bin\makensis.exe over Scoop's outer 2.5KB launcher stub.
        $MakeNSIS = $null
        $ScoopNsistool = Get-Command makensis.exe -ErrorAction SilentlyContinue
        if ($ScoopNsistool) {
            $resolved = (Resolve-Path $ScoopNsistool.Source).Path
            $binCandidate = Join-Path (Split-Path -Parent (Split-Path -Parent $resolved)) "Bin\makensis.exe"
            if (Test-Path $binCandidate) {
                $MakeNSIS = Get-Item $binCandidate
            }
        }
        if (-not $MakeNSIS) {
            $MakeNSIS = Get-Command "${env:ProgramFiles(x86)}\NSIS\makensis.exe" -ErrorAction SilentlyContinue
        }
        if (-not $MakeNSIS) {
            $MakeNSIS = Get-Command makensis.exe -ErrorAction SilentlyContinue
        }
        if (-not $MakeNSIS) { throw "Install NSIS 3 (choco install nsis) or use -ZipOnly." }
        $Metadata = cargo metadata --locked --format-version 1 --no-deps --manifest-path (Join-Path $RootDir "Cargo.toml") | ConvertFrom-Json
        $Version = ($Metadata.packages | Where-Object name -eq "rclash-app-cpui").version
        if (-not $Version) { throw "Cannot read rclash-app-cpui version" }
        $SetupPath = Join-Path $DistDir "Rclash-CPUI-windows-x86_64-setup.exe"
        Push-Location (Join-Path $RootDir "packaging\windows")
        $PreScript = Join-Path $RootDir "packaging\windows
clash-service-pre.ps1"
          $PostScript = Join-Path $RootDir "packaging\windows
clash-service-post.ps1"
          & $MakeNSIS.Source "/DVERSION=$Version" "/DSTAGE_DIR=$StageDir" "/DOUT_PATH=$SetupPath" `
            (Join-Path $RootDir "packaging\windows\rclash.nsi")
        Pop-Location
        if ($LASTEXITCODE -ne 0) { throw "NSIS installer build failed" }
        $Packages += $SetupPath
    }
    $Lines = foreach ($pkg in $Packages) {
        $Sha = [System.Security.Cryptography.SHA256]::Create()
        try {
            $Stream = [System.IO.File]::OpenRead($pkg)
            try { $HashBytes = $Sha.ComputeHash($Stream) } finally { $Stream.Dispose() }
        } finally { $Sha.Dispose() }
        $HashHex = ([System.BitConverter]::ToString($HashBytes) -replace '-', '').ToLowerInvariant()
        "$HashHex  $(Split-Path -Leaf $pkg)"
    }
    $Lines | Set-Content -Encoding ASCII (Join-Path $DistDir "SHA256SUMS.txt")
}

Write-Host "[Rclash Windows] Staged bundle at $StageDir"
