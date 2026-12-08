[CmdletBinding()]
param(
    [switch]$Canary,
    [string]$Version = "",
    [string]$Dir = "",
    [string]$Mirror = "",
    [string]$BaseUrl = "",
    [switch]$InstallSkill,
    [switch]$NoVerify
)

$ErrorActionPreference = "Stop"

$Repo = if ($env:P2PCLI_REPO) { $env:P2PCLI_REPO } else { "ILoveBingLu/P2PCLI" }
$InstallDir = if ($Dir) { $Dir } elseif ($env:P2PCLI_INSTALL_DIR) { $env:P2PCLI_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "P2PCLI\bin" }

function Prefix-Url([string]$Raw) {
    if ($Mirror) {
        return ($Mirror.TrimEnd("/") + "/" + $Raw)
    }
    return $Raw
}

$Arch = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString().ToLowerInvariant()
switch ($Arch) {
    "x64"   { $Target = "x86_64-pc-windows-msvc";  $LegacyArch = "x64" }
    "arm64" { $Target = "aarch64-pc-windows-msvc"; $LegacyArch = "arm64" }
    "x86"   { $Target = "i686-pc-windows-msvc";    $LegacyArch = "x86" }
    default { throw "Unsupported Windows architecture: $Arch" }
}

if ($Version) {
    $Version = $Version -replace '^(canary-)?v', ''
    if ($Version -match '-canary\.') {
        $Canary = $true
    }
}

if (-not $BaseUrl) {
    if (-not $Version) {
        $ManifestUrl = if ($Canary) {
            Prefix-Url "https://github.com/$Repo/releases/download/canary/latest.json"
        } else {
            Prefix-Url "https://github.com/$Repo/releases/latest/download/latest.json"
        }
        $Manifest = Invoke-RestMethod -Uri $ManifestUrl -UseBasicParsing
        $Version = [string]$Manifest.version
        if (-not $Version) {
            throw "Failed to read version from $ManifestUrl"
        }
    }
    if ($Canary -or ($Version -match '-canary\.')) {
        $Tag = "canary-v$Version"
        $FilePrefix = "P2PCLI-Canary"
    } else {
        $Tag = "v$Version"
        $FilePrefix = "P2PCLI"
    }
    $BaseUrl = Prefix-Url "https://github.com/$Repo/releases/download/$Tag"
} else {
    $BaseUrl = $BaseUrl.TrimEnd("/")
    if (-not $Version) {
        $Manifest = Invoke-RestMethod -Uri "$BaseUrl/latest.json" -UseBasicParsing
        $Version = [string]$Manifest.version
        if (-not $Version) {
            throw "Failed to read version from $BaseUrl/latest.json"
        }
    }
    $FilePrefix = if ($Canary -or ($Version -match '-canary\.')) { "P2PCLI-Canary" } else { "P2PCLI" }
}

$TempDir = Join-Path ([System.IO.Path]::GetTempPath()) ("p2pcli-install-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $TempDir | Out-Null

function Verify-Checksum([string]$FileName, [string]$FilePath) {
    if ($NoVerify) { return }
    $SumsPath = Join-Path $TempDir "SHA256SUMS"
    if (-not (Test-Path $SumsPath)) {
        Invoke-WebRequest -Uri "$BaseUrl/SHA256SUMS" -OutFile $SumsPath -UseBasicParsing
    }
    $Expected = $null
    foreach ($Line in Get-Content $SumsPath) {
        if ($Line -match '^([0-9a-fA-F]{64})\s+(.+)$' -and $Matches[2].Trim() -eq $FileName) {
            $Expected = $Matches[1].ToLowerInvariant()
            break
        }
    }
    if (-not $Expected) {
        throw "SHA256SUMS does not contain entry for $FileName"
    }
    $Actual = (Get-FileHash -Path $FilePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($Actual -ne $Expected) {
        throw "SHA-256 verification failed for ${FileName}: expected $Expected, got $Actual"
    }
}

try {
    $CliZip = "p2pcli-cli_${Version}_${Target}.zip"
    $ArchivePath = Join-Path $TempDir $CliZip
    $ExtractDir = Join-Path $TempDir "extract"
    New-Item -ItemType Directory -Force -Path $ExtractDir | Out-Null

    Write-Host "Downloading P2PCLI CLI ($Version / $Target)..."
    $DownloadedPrimary = $false
    try {
        Invoke-WebRequest -Uri "$BaseUrl/$CliZip" -OutFile $ArchivePath -UseBasicParsing
        $DownloadedPrimary = $true
        Verify-Checksum $CliZip $ArchivePath
        Expand-Archive -Path $ArchivePath -DestinationPath $ExtractDir -Force
        $BinSrc = Join-Path $ExtractDir "p2pcli.exe"
    } catch {
        if ($DownloadedPrimary) { throw }
        $LegacyZip = "${FilePrefix}_${Version}_${LegacyArch}-portable.zip"
        $ArchivePath = Join-Path $TempDir $LegacyZip
        Write-Host "Falling back to $LegacyZip..."
        Invoke-WebRequest -Uri "$BaseUrl/$LegacyZip" -OutFile $ArchivePath -UseBasicParsing
        Verify-Checksum $LegacyZip $ArchivePath
        Expand-Archive -Path $ArchivePath -DestinationPath $ExtractDir -Force
        $Found = Get-ChildItem -Path $ExtractDir -Recurse -Filter "p2pcli.exe" | Select-Object -First 1
        if (-not $Found) {
            throw "Failed to locate p2pcli.exe inside $LegacyZip"
        }
        $BinSrc = $Found.FullName
    }

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    $DestBin = Join-Path $InstallDir "p2pcli.exe"
    $TmpBin = Join-Path $InstallDir ".p2pcli.exe.tmp"
    Copy-Item -Path $BinSrc -Destination $TmpBin -Force
    Move-Item -Path $TmpBin -Destination $DestBin -Force

    Write-Host "Installed: $DestBin"
    & $DestBin --version

    if ($InstallSkill) {
        Write-Host "Installing p2pcli skill files for detected CLI AI tools..."
        & $DestBin skill install
    }

    $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    $Entries = if ($UserPath) { $UserPath -split ';' } else { @() }
    if ($Entries -notcontains $InstallDir) {
        $NewPath = if ($UserPath) { "$UserPath;$InstallDir" } else { $InstallDir }
        [Environment]::SetEnvironmentVariable("Path", $NewPath, "User")
        Write-Host "Added $InstallDir to User PATH (restart terminal to take effect)."
    }
} finally {
    Remove-Item -Path $TempDir -Recurse -Force -ErrorAction SilentlyContinue
}
