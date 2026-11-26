#Requires -Version 5.1
<# Hash-pinned, self-contained Windows metadata helper for Instagram links.
   No Python installation, browser cookies or user yt-dlp configuration needed. #>
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$repoRoot = Split-Path -Parent $PSScriptRoot
$lock = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'yt-dlp.lock.json') -Raw | ConvertFrom-Json
$target = Join-Path $repoRoot 'vendor\yt-dlp'
New-Item -ItemType Directory -Force -Path $target | Out-Null
$exe = Join-Path $target 'yt-dlp.exe'
$temp = Join-Path $target 'yt-dlp.exe.download'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
$ProgressPreference = 'SilentlyContinue'
if (-not (Test-Path -LiteralPath $exe) -or (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash -ne $lock.sha256) {
    Invoke-WebRequest -Uri $lock.url -OutFile $temp -UseBasicParsing
    if ((Get-FileHash -LiteralPath $temp -Algorithm SHA256).Hash -ne $lock.sha256) {
        throw 'Instagram helper checksum mismatch. The existing helper was not replaced.'
    }
    Move-Item -LiteralPath $temp -Destination $exe -Force
}
Invoke-WebRequest -Uri $lock.licenseUrl -OutFile (Join-Path $target 'YT-DLP-LICENSE.txt') -UseBasicParsing
Invoke-WebRequest -Uri $lock.thirdPartyLicensesUrl -OutFile (Join-Path $target 'THIRD-PARTY-LICENSES.txt') -UseBasicParsing
Write-Host "[ok] Instagram metadata helper $($lock.version), checksum verified"
