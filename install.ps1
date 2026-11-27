# mtp-speed-test installer for Windows (PowerShell 5.1+ or PowerShell 7+).
#
#   irm https://raw.githubusercontent.com/sulthonuladib/mtp-speed-test/main/install.ps1 | iex
#
# Since this runs through iex it takes no parameters; configure it with
# environment variables instead:
#   $env:MTP_SPEED_TEST_VERSION       release tag, e.g. 'v0.1.0' (default: latest)
#   $env:MTP_SPEED_TEST_REPO          owner/repo (default: sulthonuladib/mtp-speed-test)
#   $env:MTP_SPEED_TEST_INSTALL_DIR   install directory
#                                     (default: %LOCALAPPDATA%\Programs\mtp-speed-test\bin)
#
# Note: the MTP transfer itself is implemented on top of the Linux GVfs stack,
# so the Windows binary installs and runs but cannot talk to a phone over MTP.

$ErrorActionPreference = 'Stop'

$BinName = 'mtp-speed-test'

function Write-Info([string]$Message) { Write-Host $Message }
function Write-Err([string]$Message) {
    Write-Host "error: $Message" -ForegroundColor Red
    throw $Message
}

# TLS 1.2 for Windows PowerShell 5.1.
try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
} catch {
    # newer runtimes ignore this
}

$Repo = if ($env:MTP_SPEED_TEST_REPO) { $env:MTP_SPEED_TEST_REPO } else { 'sulthonuladib/mtp-speed-test' }
$Version = $env:MTP_SPEED_TEST_VERSION
$DownloadBase = $env:MTP_SPEED_TEST_DOWNLOAD_BASE
$InstallDir = $env:MTP_SPEED_TEST_INSTALL_DIR
$Arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }

switch ($Arch.ToUpperInvariant()) {
    'AMD64' { $Target = 'x86_64-pc-windows-msvc' }
    'ARM64' { $Target = 'aarch64-pc-windows-msvc' }
    default { Write-Err "unsupported architecture '$Arch' (only amd64 and arm64 are built)" }
}

if (-not $InstallDir) {
    $InstallDir = Join-Path $env:LOCALAPPDATA 'Programs\mtp-speed-test\bin'
}

# --- resolve the release tag --------------------------------------------------
function Resolve-LatestTag([string]$RepoName) {
    $url = "https://github.com/$RepoName/releases/latest"
    try {
        $request = [System.Net.HttpWebRequest]::Create($url)
        $request.Method = 'HEAD'
        $request.AllowAutoRedirect = $false
        $request.Timeout = 30000
        $response = $request.GetResponse()
        $location = $response.Headers['Location']
        $response.Close()
        if ($location -match '/releases/tag/([^/]+)/?$') { return $Matches[1] }
    } catch {
        # fall through to the API
    }
    try {
        $release = Invoke-RestMethod -Uri "https://api.github.com/repos/$RepoName/releases/latest" `
            -Headers @{ 'User-Agent' = "$BinName-installer" }
        if ($release.tag_name) { return $release.tag_name }
    } catch {
        # fall through to the error below
    }
    return $null
}

if (-not $Version) {
    if ($DownloadBase) {
        Write-Err 'set $env:MTP_SPEED_TEST_VERSION when using $env:MTP_SPEED_TEST_DOWNLOAD_BASE'
    }
    $Version = Resolve-LatestTag $Repo
    if (-not $Version) {
        Write-Err "could not resolve the latest release of $Repo (set `$env:MTP_SPEED_TEST_VERSION to install a specific tag)"
    }
}
$Version = $Version.TrimStart('v')
if (-not $Version) { Write-Err 'empty version' }
$Tag = "v$Version"

if ($DownloadBase) {
    $Base = $DownloadBase.TrimEnd('/')
} else {
    $Base = "https://github.com/$Repo/releases/download"
}

$Asset = "$BinName-$Version-$Target.zip"
$Url = "$Base/$Tag/$Asset"

# --- download -----------------------------------------------------------------
$TempDir = Join-Path ([System.IO.Path]::GetTempPath()) ("$BinName-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $TempDir | Out-Null

try {
    Write-Info "Installing $BinName $Version for $Target"
    Write-Info "Downloading $Url"
    $Zip = Join-Path $TempDir $Asset
    Invoke-WebRequest -Uri $Url -OutFile $Zip -UseBasicParsing

    # Verify the checksum when the release provides one.
    $Sums = Join-Path $TempDir 'SHA256SUMS'
    $HaveSums = $true
    try {
        Invoke-WebRequest -Uri "$Base/$Tag/SHA256SUMS" -OutFile $Sums -UseBasicParsing -ErrorAction Stop
    } catch {
        $HaveSums = $false
    }
    if ($HaveSums) {
        $Line = Get-Content -Path $Sums |
            Where-Object { ((($_ -split '\s+')[1]) -replace '^\./', '') -eq $Asset } |
            Select-Object -First 1
        if ($Line) {
            $Expected = ($Line -split '\s+')[0].ToLowerInvariant()
            $Actual = (Get-FileHash -Path $Zip -Algorithm SHA256).Hash.ToLowerInvariant()
            if ($Expected -ne $Actual) {
                Write-Err "checksum mismatch for $Asset (expected $Expected, got $Actual)"
            }
            Write-Info 'Checksum verified'
        }
    }

    Expand-Archive -Path $Zip -DestinationPath $TempDir -Force
    $Exe = Get-ChildItem -Path $TempDir -Recurse -Filter "$BinName.exe" -File |
        Select-Object -First 1
    if (-not $Exe) { Write-Err "binary not found inside $Asset" }

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    $Dest = Join-Path $InstallDir "$BinName.exe"
    Copy-Item -Path $Exe.FullName -Destination $Dest -Force

    $InstalledVersion = try { (& $Dest --version 2>$null | Select-Object -First 1) } catch { $null }
    if (-not $InstalledVersion) { $InstalledVersion = "$BinName $Version" }
    Write-Info "Installed $InstalledVersion to $Dest"

    # --- PATH -----------------------------------------------------------------
    $UserPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (-not $UserPath) { $UserPath = '' }
    $Entries = @($UserPath -split ';' | Where-Object { $_ })
    $AddedToPath = $false
    if ($Entries -notcontains $InstallDir) {
        $NewPath = if ($UserPath.TrimEnd(';')) { $UserPath.TrimEnd(';') + ';' + $InstallDir } else { $InstallDir }
        [Environment]::SetEnvironmentVariable('Path', $NewPath, 'User')
        $AddedToPath = $true
    }
    $env:Path = "$env:Path;$InstallDir"

    Write-Info ''
    if ($AddedToPath) {
        Write-Info "Added $InstallDir to your user PATH."
        Write-Info 'Open a new terminal, then run:'
    } else {
        Write-Info "$InstallDir is already on your user PATH. Run:"
    }
    Write-Info "  $BinName --help"
    Write-Info ''
    Write-Info 'If PATH did not pick it up, add it manually with:'
    Write-Info "  [Environment]::SetEnvironmentVariable('Path', [Environment]::GetEnvironmentVariable('Path','User') + ';$InstallDir', 'User')"
    Write-Info ''
    Write-Warning 'This Windows build cannot reach a phone over MTP/adb; both need Linux with gvfs/libmtp or adb.'
} finally {
    Remove-Item -Recurse -Force $TempDir -ErrorAction SilentlyContinue
}
