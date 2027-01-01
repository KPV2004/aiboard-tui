$ErrorActionPreference = "Stop"

$Repo = "KPV2004/aiboard-tui"
$Target = "x86_64-pc-windows-msvc"
$InstallDir = if ($env:PILOTBOARD_INSTALL_DIR) { $env:PILOTBOARD_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "Programs\PilotBoard" }

if ($env:PILOTBOARD_VERSION) {
    $Tag = if ($env:PILOTBOARD_VERSION.StartsWith("v")) { $env:PILOTBOARD_VERSION } else { "v$($env:PILOTBOARD_VERSION)" }
} else {
    $Release = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases/latest"
    $Tag = $Release.tag_name
}

$Archive = "pilotboard-$Tag-$Target.zip"
$BaseUrl = "https://github.com/$Repo/releases/download/$Tag"
$TmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("pilotboard-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $TmpDir -Force | Out-Null

try {
    Write-Host "Installing PilotBoard $Tag ($Target)..."
    $ZipPath = Join-Path $TmpDir $Archive
    $ShaPath = Join-Path $TmpDir "$Archive.sha256"
    Invoke-WebRequest -Uri "$BaseUrl/$Archive" -OutFile $ZipPath
    Invoke-WebRequest -Uri "$BaseUrl/$Archive.sha256" -OutFile $ShaPath

    $Expected = (Get-Content $ShaPath -Raw).Trim().Split()[0].ToLower()
    $Actual = (Get-FileHash $ZipPath -Algorithm SHA256).Hash.ToLower()
    if ($Expected -ne $Actual) {
        throw "SHA-256 checksum mismatch for $Archive (expected $Expected, got $Actual)"
    }

    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
    Expand-Archive -Path $ZipPath -DestinationPath $InstallDir -Force

    $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    if (-not $UserPath -or ($UserPath.Split(";") -notcontains $InstallDir)) {
        $NewPath = if ($UserPath) { "$UserPath;$InstallDir" } else { $InstallDir }
        [Environment]::SetEnvironmentVariable("Path", $NewPath, "User")
        Write-Host "Added $InstallDir to your user PATH. Restart your terminal to run 'aiboard'."
    }
    Write-Host "Installed aiboard.exe to $InstallDir\aiboard.exe"
} finally {
    Remove-Item -Recurse -Force $TmpDir -ErrorAction SilentlyContinue
}
