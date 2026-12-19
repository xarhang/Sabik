# Sabik (`sabik`) installer for Windows PowerShell.
# Usage:
#   irm https://raw.githubusercontent.com/xarhang/sabik/main/install.ps1 | iex

$ErrorActionPreference = "Stop"

$Repo = "xarhang/sabik"
$InstallDir = if ($env:SABIK_INSTALL_DIR) { $env:SABIK_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "sabik\bin" }
$Asset = "sabik-windows-x86_64.zip"
$BaseUrl = if ($env:SABIK_VERSION) {
    "https://github.com/$Repo/releases/download/$($env:SABIK_VERSION)"
} else {
    "https://github.com/$Repo/releases/latest/download"
}

$TmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("sabik-install-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $TmpDir | Out-Null
New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null

try {
    $ZipPath = Join-Path $TmpDir $Asset
    $ShaPath = Join-Path $TmpDir "$Asset.sha256"

    Write-Host "Downloading $Asset..."
    Invoke-WebRequest -Uri "$BaseUrl/$Asset" -OutFile $ZipPath -UseBasicParsing
    Invoke-WebRequest -Uri "$BaseUrl/$Asset.sha256" -OutFile $ShaPath -UseBasicParsing

    Write-Host "Verifying SHA-256 checksum..."
    $Expected = ((Get-Content $ShaPath -Raw).Trim() -split '\s+')[0].ToLower()
    $Actual = (Get-FileHash $ZipPath -Algorithm SHA256).Hash.ToLower()
    if ($Actual -ne $Expected) {
        throw "SHA-256 mismatch! Expected $Expected, got $Actual"
    }

    Expand-Archive -Path $ZipPath -DestinationPath $TmpDir -Force
    Copy-Item (Join-Path $TmpDir "sabik.exe") (Join-Path $InstallDir "sabik.exe") -Force

    $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    if (-not ($UserPath -split ";" | Where-Object { $_ -eq $InstallDir })) {
        $NewPath = if ([string]::IsNullOrEmpty($UserPath)) { $InstallDir } else { "$UserPath;$InstallDir" }
        [Environment]::SetEnvironmentVariable("Path", $NewPath, "User")
        Write-Host "Added $InstallDir to your User PATH (restart terminal to apply)."
    }

    Write-Host "Installed: $(Join-Path $InstallDir 'sabik.exe')"
    Write-Host "Run: sabik --help"
}
finally {
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $TmpDir
}
