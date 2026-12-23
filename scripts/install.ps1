$ErrorActionPreference = "Stop"

$Repo = if ($env:TOKION_REPO) { $env:TOKION_REPO } else { "traglodit22/tokion-code" }
$Version = if ($env:TOKION_VERSION) { $env:TOKION_VERSION } else { "latest" }
$InstallDir = if ($env:TOKION_INSTALL_DIR) { $env:TOKION_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "TokionCode\bin" }

$Target = "x86_64-pc-windows-msvc"
$Archive = "tokion-code-$Target.zip"
$BaseUrl = if ($Version -eq "latest") {
    "https://github.com/$Repo/releases/latest/download"
} else {
    "https://github.com/$Repo/releases/download/$Version"
}

$TmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("tokion-install-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $TmpDir | Out-Null

try {
    $ArchivePath = Join-Path $TmpDir $Archive
    $SumPath = "$ArchivePath.sha256"

    Write-Host "Downloading $Archive from $BaseUrl..."
    Invoke-WebRequest -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath
    Invoke-WebRequest -Uri "$BaseUrl/$Archive.sha256" -OutFile $SumPath

    $Expected = ((Get-Content $SumPath -Raw).Trim() -split '\s+')[0].ToLower()
    $Actual = (Get-FileHash -Path $ArchivePath -Algorithm SHA256).Hash.ToLower()
    if ($Expected -ne $Actual) {
        throw "Checksum mismatch! Expected $Expected, got $Actual"
    }

    $ExtractDir = Join-Path $TmpDir "extract"
    New-Item -ItemType Directory -Path $ExtractDir -Force | Out-Null
    Expand-Archive -Path $ArchivePath -DestinationPath $ExtractDir -Force
    $BinSrc = Join-Path $ExtractDir "tokion-code.exe"
    if (-not (Test-Path $BinSrc)) {
        throw "Archive did not contain tokion-code.exe"
    }
    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
    Copy-Item -Path $BinSrc -Destination (Join-Path $InstallDir "tokion-code.exe") -Force

    $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    if (-not ($UserPath -split ';' | Where-Object { $_ -eq $InstallDir })) {
        $NewPath = if ($UserPath) { "$UserPath;$InstallDir" } else { $InstallDir }
        [Environment]::SetEnvironmentVariable("Path", $NewPath, "User")
        Write-Host "Added $InstallDir to user PATH. Restart your terminal."
    }

    Write-Host "Installed tokion-code.exe to $InstallDir\tokion-code.exe"
    Write-Host "Run: tokion-code login --provider apirf --api-key YOUR_KEY; tokion-code"
} finally {
    Remove-Item -Path $TmpDir -Recurse -Force -ErrorAction SilentlyContinue
}
