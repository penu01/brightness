param(
    [Parameter(Mandatory = $true)]
    [string]$Destination
)

$ErrorActionPreference = 'Stop'
$cache = Join-Path $PSScriptRoot 'target/angle'
$baseUrl = 'https://repo.msys2.org/mingw/clang64'
$packages = @(
    @{
        Name = 'angleproject-2.1.r25748.890b5d8f-3'
        Hash = '71c0daec0503735a15b441bd45cb55296715fd03b89e1ad3a7dc460eabbad56a'
        Files = @('libEGL.dll', 'libGLESv2.dll')
        License = 'angleproject'
    },
    @{
        Name = 'libc%2B%2B-runtime-23.1.8-1'
        Hash = '4a5930642e2763b04c2d217d2c65fd07cf803ea5e99c4c190a7f73ecc14bc7c1'
        Files = @('libc++.dll')
        License = 'libc++-runtime'
    },
    @{
        Name = 'libunwind-23.1.8-1'
        Hash = '8d4c687167cb1d9662b8c8e86e927c832204fe634a5af588645a790065c7970b'
        Files = @('libunwind.dll')
        License = 'libunwind'
    },
    @{
        Name = 'zlib-1.4-3'
        Hash = '7aa94952f051c8fc18af1d0eb893f29935fba83fc9f1a5dc7714e77ad64dac0d'
        Files = @('zlib1.dll')
        License = 'zlib'
    }
)

function Get-Sha256([string]$Path) {
    $hash = [System.Security.Cryptography.SHA256]::Create()
    try {
        $stream = [System.IO.File]::OpenRead($Path)
        try {
            [System.BitConverter]::ToString($hash.ComputeHash($stream)).Replace('-', '')
        } finally {
            $stream.Dispose()
        }
    } finally {
        $hash.Dispose()
    }
}

$null = New-Item -ItemType Directory -Force -Path $cache
foreach ($package in $packages) {
    $filename = "mingw-w64-clang-x86_64-$($package.Name)-any.pkg.tar.zst"
    $archive = Join-Path $cache $filename
    if (!(Test-Path -LiteralPath $archive) -or
        (Get-Sha256 $archive) -ne $package.Hash) {
        $download = "$archive.download"
        Invoke-WebRequest -UseBasicParsing -Uri "$baseUrl/$filename" -OutFile $download
        if ((Get-Sha256 $download) -ne $package.Hash) {
            throw "SHA-256 verification failed for $filename"
        }
        Move-Item -LiteralPath $download -Destination $archive -Force
    }

    $entries = @(foreach ($file in $package.Files) { "clang64/bin/$file" })
    $licensePath = "clang64/share/licenses/$($package.License)/LICENSE"
    tar.exe -xf $archive -C $cache @entries $licensePath
    if ($LASTEXITCODE -ne 0) { throw "Could not extract $filename" }
}

$licenses = Join-Path $Destination 'graphics-licenses'
$null = New-Item -ItemType Directory -Force -Path $licenses
foreach ($package in $packages) {
    foreach ($file in $package.Files) {
        Copy-Item -LiteralPath (Join-Path $cache "clang64/bin/$file") -Destination $Destination
    }
    $license = $package.License
    Copy-Item -LiteralPath (Join-Path $cache "clang64/share/licenses/$license/LICENSE") `
        -Destination (Join-Path $licenses "$license.txt")
}
