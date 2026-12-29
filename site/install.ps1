# Installs Glide for the current user on Windows 10 or 11:
#   irm https://siddhant-kashyap.github.io/Heimdall/install.ps1 | iex
# Downloads the latest release, checks its SHA-256 sum, then runs `glide setup` (speech
# models and the agent) and `glide install` (starts Glide now and at every sign-in), and
# adds Glide's folder to your PATH.
$ErrorActionPreference = 'Stop'
$repo = 'Siddhant-Kashyap/Heimdall'

$releases = Invoke-RestMethod "https://api.github.com/repos/$repo/releases"
$release = $releases | Where-Object { $_.assets.name -like '*x86_64-pc-windows-msvc.zip' } | Select-Object -First 1
if (-not $release) { throw 'There is no Windows download yet.' }
$asset = $release.assets | Where-Object { $_.name -like '*x86_64-pc-windows-msvc.zip' } | Select-Object -First 1
$sumAsset = $release.assets | Where-Object { $_.name -eq "$($asset.name).sha256" } | Select-Object -First 1
Write-Host "Glide $($release.tag_name)"

$tmp = Join-Path $env:TEMP "glide-$($release.tag_name)"
New-Item -ItemType Directory -Force $tmp | Out-Null
$zip = Join-Path $tmp $asset.name
Invoke-WebRequest $asset.browser_download_url -OutFile $zip -UseBasicParsing
if (-not $sumAsset) { throw 'The download has no checksum; not installing it.' }
$want = ((Invoke-WebRequest $sumAsset.browser_download_url -UseBasicParsing).Content -split '\s+')[0]
$got = (Get-FileHash $zip -Algorithm SHA256).Hash
if ($want -ne $got) { throw "The download is damaged (checksum $got, expected $want)." }
Expand-Archive $zip -DestinationPath $tmp -Force

$glide = Join-Path $tmp 'glide.exe'
& $glide setup
if ($LASTEXITCODE -ne 0) { throw 'glide setup failed.' }
& $glide install
if ($LASTEXITCODE -ne 0) { throw 'glide install failed.' }

$dir = Join-Path $env:LOCALAPPDATA 'Programs\Glide'
$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
if (-not (($userPath -split ';') -contains $dir)) {
    [Environment]::SetEnvironmentVariable('Path', ($userPath.TrimEnd(';') + ";$dir"), 'User')
    Write-Host "Added $dir to your PATH. Open a new terminal to use 'glide'."
}
