# Installs the program podnest on Windows, or replaces it with the newest version:
#
#   irm https://podnest.dev/cli.ps1 | iex
#
# $env:PODNEST_VERSION = '0.1.5' takes that version, and $env:PODNEST_INSTALL_DIR another folder than
# %LOCALAPPDATA%\Programs\podnest. It needs no administrator.

function Install-Podnest {
  $ErrorActionPreference = 'Stop'
  $ProgressPreference = 'SilentlyContinue' # The bar makes downloads many times slower.
  [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

  # Windows on ARM runs programs for x86_64 too.
  $package = 'podnest-windows-x86_64.zip'
  $from = if ($env:PODNEST_DOWNLOADS) { $env:PODNEST_DOWNLOADS } else {
    'https://github.com/sandipansingh/podnest/releases'
  }
  $from += if ($env:PODNEST_VERSION) { "/download/v$env:PODNEST_VERSION" } else { '/latest/download' }
  $folder = if ($env:PODNEST_INSTALL_DIR) { $env:PODNEST_INSTALL_DIR } else {
    Join-Path $env:LOCALAPPDATA 'Programs\podnest'
  }
  $work = Join-Path ([IO.Path]::GetTempPath()) "podnest-$([Guid]::NewGuid())"
  New-Item -ItemType Directory -Force $work, $folder | Out-Null
  try {
    Write-Host 'Downloading podnest for Windows'
    Invoke-WebRequest -UseBasicParsing "$from/SHA256SUMS" -OutFile "$work\SHA256SUMS"
    Invoke-WebRequest -UseBasicParsing "$from/$package" -OutFile "$work\$package"
    $wanted = Get-Content "$work\SHA256SUMS" | ForEach-Object { , ($_ -split '\s+') } |
      Where-Object { $_[1] -eq $package } | ForEach-Object { $_[0] }
    if (-not $wanted) { throw "The release has no checksum for $package. Nothing was installed." }
    if ((Get-FileHash -Algorithm SHA256 "$work\$package").Hash -ne $wanted) {
      throw "The checksum of $package is wrong. Nothing was installed. Please try again."
    }
    Expand-Archive "$work\$package" "$work\new"
    $version = & "$work\new\podnest.exe" --version
    if ($LASTEXITCODE -ne 0) { throw 'The program does not start here. Nothing was installed.' }
    Move-Item -Force "$work\new\podnest.exe" "$folder\podnest.exe"
    Write-Host "Installed $version as $folder\podnest.exe"
  }
  finally {
    Remove-Item -Recurse -Force $work
  }

  # A folder that somebody chose is theirs to add.
  if (-not $env:PODNEST_INSTALL_DIR) {
    $path = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (($path -split ';') -notcontains $folder) {
      [Environment]::SetEnvironmentVariable('Path', "$path;$folder".TrimStart(';'), 'User')
    }
    # A terminal that was open before does not know it yet.
    if (($env:Path -split ';') -notcontains $folder) { $env:Path += ";$folder" }
  }
  Write-Host 'Next: podnest login <address of your dashboard>'
}

# On the last line, so that a download that was cut off does nothing.
Install-Podnest
