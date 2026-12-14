#Requires -Version 5.1
param(
    [Parameter(Mandatory)][string]$Key,
    [string]$Cli = "$PSScriptRoot\..\..\island\target\release\island-cli.exe"
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$Key = (Get-Item -LiteralPath $Key).FullName
$Cli = (Get-Item -LiteralPath $Cli).FullName
$root = (Get-Item "$PSScriptRoot\..").FullName
$target = Join-Path $root 'target'
$output = Join-Path $target 'packages'
$stage = Join-Path $target ([guid]::NewGuid().ToString('N'))
# 插件各自携带直接依赖的模块；其余模块供其他插件自行选用。
$modules = [ordered]@{
    battery = @('power')
    bilibili = @('http', 'bilibili')
    devices = @('devices')
    media = @('media')
    network = @('network')
    nodeseek = @('http', 'json', 'nodeseek')
    privacy = @()
    resources = @('resources')
    timer = @()
    translate = @('clipboard', 'http', 'json', 'selection', 'utf8')
    weather = @('http', 'json')
}

$flags = $env:CARGO_ENCODED_RUSTFLAGS
$link = $env:_LINK_
Push-Location -LiteralPath $root
try {
    # 防止 DLL 泄露本机源码和调试文件路径。
    $env:CARGO_ENCODED_RUSTFLAGS = @("--remap-path-prefix=$env:USERPROFILE=/build", "--remap-path-prefix=$root=/plugins") -join [char]31
    $env:_LINK_ = "$link /PDBALTPATH:%_PDB%"
    cargo build --workspace --release --locked --target-dir $target --target x86_64-pc-windows-msvc
    if ($LASTEXITCODE) { throw '原生模块构建失败' }
    [void][IO.Directory]::CreateDirectory($output)
    foreach ($id in $modules.Keys) {
        $dir = Join-Path $stage $id
        [void][IO.Directory]::CreateDirectory($dir)
        Copy-Item -LiteralPath "plugins\$id.lua" -Destination "$dir\init.lua"
        foreach ($name in $modules[$id]) {
            [void][IO.Directory]::CreateDirectory("$dir\island")
            Copy-Item -LiteralPath "$target\x86_64-pc-windows-msvc\release\island_$name.dll" -Destination "$dir\island\$name.dll"
        }
        $file = "$stage\$id.island"
        & $Cli pack $dir --key $Key --output $file
        if ($LASTEXITCODE) { throw "$id 打包失败" }
        $filename = & $Cli verify $file
        if ($LASTEXITCODE -or $filename -notmatch "^$id-\d+\.\d+\.\d+\.island$") { throw "$id 校验失败" }
        Move-Item -LiteralPath $file -Destination "$output\$filename" -Force
        Write-Output "$output\$filename"
    }
} finally {
    Pop-Location
    $env:CARGO_ENCODED_RUSTFLAGS = $flags
    $env:_LINK_ = $link
    if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
}
