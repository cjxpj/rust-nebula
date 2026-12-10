# 打包脚本共用：路径、输出与命令检查（由各 *.ps1 dot-source 引入）。
$ErrorActionPreference = 'Stop'

$Root = Split-Path -Parent $PSScriptRoot
Set-Location $Root

# 打印阶段标题。
function Write-Step([string]$Message) {
    Write-Host "==> $Message" -ForegroundColor Cyan
}

# 上一条原生命令失败时终止，并回传退出码。
function Assert-Ok([string]$What) {
    if ($LASTEXITCODE -ne 0) {
        Write-Host "$What 失败（退出码 $LASTEXITCODE）" -ForegroundColor Red
        exit $LASTEXITCODE
    }
}

# 创建目录（已存在不报错）。
function New-Dir([string]$Path) {
    New-Item -ItemType Directory -Force $Path | Out-Null
}

# 切到平台独立 target 目录：Cargo 的 build directory 锁按 target 根判定，
# 各平台分到 target/<平台> 后才能真正并行，也不会互相删中间产物。
function Use-TargetDir([string]$Name) {
    $dir = Join-Path $Root "target/$Name"
    New-Dir $dir
    $env:CARGO_TARGET_DIR = $dir
    return $dir
}

# 命令是否存在（用于 upx / cargo-zigbuild 等可选工具检查）。
function Test-Command([string]$Name) {
    return [bool](Get-Command $Name -ErrorAction SilentlyContinue)
}

# 校验尾部包魔数：NEBULABUNDLE-V2 必须落在文件最后 16 字节。
# bundle::read_self() 只按最后 25 字节解析，魔数被顶走时不会报错，而是在 release 下
# 静默 return Ok(None)（不释放 pkg / start），所以必须在打包脚本里硬性拦住。
function Assert-BundleTail([string]$Path) {
    if (-not (Test-Path $Path -PathType Leaf)) {
        Write-Host "缺少产物：$Path" -ForegroundColor Red
        exit 1
    }
    $fs = [System.IO.File]::OpenRead((Resolve-Path $Path).ProviderPath)
    try {
        if ($fs.Length -lt 25) {
            Write-Host "产物过小，不可能含包体：$Path" -ForegroundColor Red
            exit 1
        }
        $fs.Seek($fs.Length - 16, [System.IO.SeekOrigin]::Begin) | Out-Null
        $buf = New-Object byte[] 16
        [void]$fs.Read($buf, 0, 16)
        $magic = [System.Text.Encoding]::ASCII.GetString($buf, 0, 15)
        if ($magic -ne 'NEBULABUNDLE-V2') {
            Write-Host "尾部包魔数校验失败：$Path 末尾为 '$magic'，不是 NEBULABUNDLE-V2" -ForegroundColor Red
            Write-Host "提示：UPX 必须在 nebula-pack 之前执行，否则包体被 UPX 元数据顶走。" -ForegroundColor Yellow
            exit 1
        }
        Write-Host "尾部包魔数校验通过：$Path" -ForegroundColor Green
    } finally {
        $fs.Close()
    }
}

# 打印产物路径与大小。
function Show-Output([string]$Path) {
    if (Test-Path $Path -PathType Leaf) {
        $item = Get-Item $Path
        Write-Host ("输出：{0}（{1:N1} MB）" -f $item.FullName, ($item.Length / 1MB)) -ForegroundColor Green
    }
}
