[CmdletBinding()]
param(
    [string]$TargetDir = (Join-Path $PSScriptRoot '..\target'),
    [string]$OutDir
)
$ErrorActionPreference = 'Stop'
$version = '0.15.14'
$revision = '6675f020fad3fd9405a172041dbc7b03ee7797e2'
$repo = 'https://github.com/Myriad-Dreamin/tinymist.git'
$src = Join-Path $TargetDir 'tinymist-src'
$dist = Join-Path $TargetDir 'sidecar'
$binary = Join-Path $dist 'tinymist.exe'
$manifest = Join-Path $dist 'tinymist.version'
function Get-TinymistManifest {
    $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $binary).Hash.ToLowerInvariant()
    "version=$version" + [char]10 + "commit=$revision" + [char]10 + "sha256=$hash"
}
if (!(Test-Path -LiteralPath $binary -PathType Leaf) -or !(Test-Path -LiteralPath $manifest -PathType Leaf) -or
    ([string](Get-Content -Raw -LiteralPath $manifest)).Trim() -cne (Get-TinymistManifest)) {
    if (!(Test-Path -LiteralPath $src)) {
        git clone --depth 1 --single-branch --branch "v$version" $repo $src
        if ($LASTEXITCODE) { throw 'Tinymist clone failed' }
    }
    if ((git -C $src rev-parse HEAD) -cne $revision -or
        (git -C $src rev-parse "v$version^{commit}") -cne $revision -or
        (git -C $src remote get-url origin) -cne $repo -or
        (git -C $src status --porcelain --untracked-files=all) -or $LASTEXITCODE) {
        throw "Expected clean upstream v$version at $revision in $src"
    }
    $build = Join-Path $TargetDir 'tinymist-build'
    cargo build --release --locked --manifest-path (Join-Path $src 'Cargo.toml') --target-dir $build -p tinymist-cli --bin tinymist
    if ($LASTEXITCODE) { throw 'Tinymist build failed' }
    $built = Join-Path $build 'release\tinymist.exe'
    $info = & $built --version
    if ($LASTEXITCODE -or $info[0] -cne "tinymist v$version") { throw "Expected tinymist v$version" }
    New-Item -ItemType Directory -Force -Path $dist | Out-Null
    Copy-Item -LiteralPath $built -Destination $binary -Force
    Set-Content -LiteralPath $manifest -Encoding ascii -Value (Get-TinymistManifest)
}
if ($OutDir) {
    New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
    Copy-Item -LiteralPath $binary,$manifest -Destination $OutDir -Force
}
Get-Content -LiteralPath $manifest
