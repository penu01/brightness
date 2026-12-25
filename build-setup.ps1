param([string]$Compiler)

$ErrorActionPreference = 'Stop'
$distribution = Join-Path $PSScriptRoot 'dist'
$payload = Join-Path $distribution 'DimKit'
$app = Join-Path $payload 'DimKit.exe'
if (!(Test-Path -LiteralPath $app)) {
    throw 'Setup paketlenecek DimKit.exe dosyasını bulamadı. Önce build.bat dosyasını çalıştırın.'
}

$previousNsisDir = $env:NSISDIR
try {
    if (!$Compiler) {
        $command = Get-Command 'makensis.exe' -CommandType Application -ErrorAction SilentlyContinue |
            Select-Object -First 1
        if ($command) {
            $Compiler = $command.Source
        } else {
            $cache = Join-Path $PSScriptRoot 'target/setup-tools'
            $package = 'mingw-w64-ucrt-x86_64-nsis-3.13-3-any.pkg.tar.zst'
            $archive = Join-Path $cache $package
            $expectedHash = 'd3a37a8df98b8da0369d501d30e434696e7bfdc36651cc5c006f1d7e3749636b'
            $Compiler = Join-Path $cache 'ucrt64/bin/makensis.exe'
            $env:NSISDIR = Join-Path $cache 'ucrt64/share/nsis'
            $null = New-Item -ItemType Directory -Force -Path $cache
            if (!(Test-Path -LiteralPath $archive)) {
                $download = "$archive.download"
                Invoke-WebRequest -UseBasicParsing -Uri "https://repo.msys2.org/mingw/ucrt64/$package" -OutFile $download
                if ((Get-FileHash -LiteralPath $download).Hash -ne $expectedHash) {
                    throw 'İndirilen NSIS arşivinin SHA-256 özeti eşleşmedi.'
                }
                Move-Item -LiteralPath $download -Destination $archive
            }
            if ((Get-FileHash -LiteralPath $archive).Hash -ne $expectedHash) {
                throw 'Önbellekteki NSIS arşivinin SHA-256 özeti eşleşmedi.'
            }
            if (!(Test-Path -LiteralPath $Compiler) -or !(Test-Path -LiteralPath $env:NSISDIR)) {
                tar.exe -xf $archive -C $cache
                if ($LASTEXITCODE -ne 0) { throw 'NSIS arşivi çıkarılamadı.' }
            }
        }
    }

    $version = [Diagnostics.FileVersionInfo]::GetVersionInfo($app)
    $staged = Join-Path $PSScriptRoot 'target/DimKit-Setup.exe'
    $script = Join-Path $PSScriptRoot 'setup/DimKit.nsi'
    $options = @(
        '/V2', '/WX', '/INPUTCHARSET', 'UTF8'
        "/DPayloadDir=$payload", "/DSetupPath=$staged"
        "/DProductVersion=$($version.ProductVersion)", "/DBinaryVersion=$($version.FileVersion)"
    )
    & $Compiler @options $script
    if ($LASTEXITCODE -ne 0) { throw 'DimKit Setup derlenemedi.' }

    $output = Join-Path $distribution 'DimKit-Setup.exe'
    Move-Item -LiteralPath $staged -Destination $output -Force
    Write-Output $output
} finally {
    $env:NSISDIR = $previousNsisDir
}
