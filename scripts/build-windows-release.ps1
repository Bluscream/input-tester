# Builds the Windows release assets from one compile: the portable exe and the per-user NSIS
# setup, plus SHA256SUMS, into the given folder (default: dist/).
#
# Build paths are remapped (`--remap-path-prefix`): the user profile becomes C:\Users\user, the
# rustup home C:\rustup, the cargo home C:\cargo, the repository C:\build. The build fails if
# the portable exe, the setup, or any file the setup unpacks to (7-Zip needed) still contains
# one of those paths or a /run/media or /var/home prefix. The bare user name is not searched
# for on its own: it can be part of public names (the author's, "blue", "Bluetooth").
#
# Usage: scripts/build-windows-release.ps1 [-Out <dir>]
param([string]$Out = '')
$ErrorActionPreference = 'Stop'

$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $Out) { $Out = Join-Path $repo 'dist' }
$version = (Get-Content (Join-Path $repo 'src-tauri\tauri.conf.json') -Raw | ConvertFrom-Json).version
if (-not $version) { throw 'no version in src-tauri/tauri.conf.json' }
if (-not (Get-Command 7z -ErrorAction SilentlyContinue)) { throw '7z is needed to check the setup' }

$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $env:USERPROFILE '.rustup' }
# rustc applies the last matching remap, so the general home comes first.
$remaps = @(
    "--remap-path-prefix=$env:USERPROFILE=C:\Users\user",
    "--remap-path-prefix=$rustupHome=C:\rustup",
    "--remap-path-prefix=$cargoHome=C:\cargo",
    "--remap-path-prefix=$repo=C:\build"
)
# The encoded form separates flags by 0x1F, so paths may contain spaces. Cargo ignores RUSTFLAGS
# when it is set: carry over what is there.
$separator = [string][char]0x1F
$flags = if ($env:CARGO_ENCODED_RUSTFLAGS) { $env:CARGO_ENCODED_RUSTFLAGS -split $separator }
    elseif ($env:RUSTFLAGS) { $env:RUSTFLAGS.Trim() -split '\s+' }
$env:CARGO_ENCODED_RUSTFLAGS = (@($flags) + $remaps | Where-Object { $_ }) -join $separator

New-Item -ItemType Directory -Force $Out | Out-Null
$portable = Join-Path $Out 'input-tester-windows-x64.exe'
$setup = Join-Path $Out 'input-tester-windows-x64-setup.exe'
Push-Location $repo
try {
    # Where the Tauri build puts its output: it runs cargo in src-tauri, so ask cargo from there.
    Push-Location src-tauri
    try {
        $target = (cargo metadata --format-version 1 --no-deps | ConvertFrom-Json).target_directory
    } finally { Pop-Location }
    $release = Join-Path $target 'release'
    npx tauri build --no-bundle
    if ($LASTEXITCODE -ne 0) { throw "build failed ($LASTEXITCODE)" }
    # The bare binary before bundling: `tauri bundle` patches the bundle type into it in place.
    Copy-Item (Join-Path $release 'input-tester.exe') $portable -Force
    npx tauri bundle --bundles nsis
    if ($LASTEXITCODE -ne 0) { throw "bundling failed ($LASTEXITCODE)" }
    Copy-Item (Join-Path $release "bundle\nsis\Input Tester_${version}_x64-setup.exe") $setup -Force
} finally { Pop-Location }

$patterns = @($env:USERPROFILE, "Users\$env:USERNAME", "home/$env:USERNAME", $cargoHome, $rustupHome,
    $repo, '/run/media/', '/var/home/') | Select-Object -Unique
function Measure-Leaks([string]$file) {
    $bytes = [IO.File]::ReadAllBytes($file)
    $n = 0
    if ($bytes.Length -eq 0) { return 0 }
    # UTF-16 strings can start at an odd offset too.
    $utf16 = [Text.Encoding]::Unicode
    foreach ($text in [Text.Encoding]::ASCII.GetString($bytes), $utf16.GetString($bytes),
        $utf16.GetString($bytes, 1, $bytes.Length - 1)) {
        foreach ($p in $patterns) {
            foreach ($form in ($p, $p.Replace('\', '/'), $p.Replace('\', '\\') | Select-Object -Unique)) {
                $c = [regex]::Matches($text, [regex]::Escape($form), 'IgnoreCase').Count
                if ($c) { Write-Host "leak in $(Split-Path $file -Leaf): '$form' x$c"; $n += $c }
            }
        }
    }
    $n
}
$check = Join-Path ([IO.Path]::GetTempPath()) "it-leakcheck-$([guid]::NewGuid())"
New-Item -ItemType Directory $check | Out-Null
try {
    7z x $setup "-o$check" -y | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "unpacking the setup failed ($LASTEXITCODE)" }
    if (-not (Get-ChildItem $check -Recurse -File -Filter 'input-tester.exe')) {
        throw 'the setup does not contain input-tester.exe'
    }
    $files = @($portable, $setup) + @(Get-ChildItem $check -Recurse -File | ForEach-Object FullName)
    $leaks = 0
    foreach ($f in $files) { $leaks += Measure-Leaks $f }
} finally { Remove-Item $check -Recurse -Force -ErrorAction SilentlyContinue }
if ($leaks) { throw "the release files contain $leaks local build paths" }
Write-Host "no local build paths in $($files.Count) files"

$sums = foreach ($f in $portable, $setup) {
    "$((Get-FileHash $f -Algorithm SHA256).Hash.ToLower())  $(Split-Path $f -Leaf)"
}
[IO.File]::WriteAllText((Join-Path $Out 'SHA256SUMS'), (($sums -join "`n") + "`n"))
Get-Content (Join-Path $Out 'SHA256SUMS')
