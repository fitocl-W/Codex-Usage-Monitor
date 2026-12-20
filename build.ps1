[CmdletBinding()]
param(
  # Extra ISCC switches, e.g. '/DAppGuid=<test GUID>' for a throwaway test build.
  # Pass arrays through -Command, not -File (-File hands over one string):
  #   powershell -NoProfile -Command "& .\build.ps1 -IsccArguments '/DAppGuid=<GUID>','/FTestSetup'"
  [string[]]$IsccArguments = @()
)

# Builds dist\CodexUsageMonitorSetup-<version>.exe with Inno Setup 6.
# The version is [workspace.package] version in Cargo.toml. The installer ships
# codex-usage-monitor.exe, app.ico, LICENSE, NOTICE.md and the font licences
# (fonts\*-OFL.txt).
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot

$cargoToml = Get-Content -LiteralPath (Join-Path $root 'Cargo.toml') -Raw -Encoding UTF8
$section = [regex]::Match($cargoToml, '(?ms)^\[workspace\.package\]\s*$(.*?)(?=^\[|\z)')
$versionMatch = [regex]::Match($section.Groups[1].Value, '(?m)^\s*version\s*=\s*"([^"]+)"')
if (-not $versionMatch.Success) { throw 'Cargo.toml 的 [workspace.package] 中没有 version。' }
$version = $versionMatch.Groups[1].Value
if ($version -notmatch '^\d+\.\d+(?:\.\d+)?$') { throw "Invalid version: $version" }

$iscc = @(
  (Get-Command ISCC.exe -ErrorAction SilentlyContinue | ForEach-Object Source),
  (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe'),
  (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'),
  (Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe')
) | Where-Object { $_ -and (Test-Path -LiteralPath $_ -PathType Leaf) } | Select-Object -First 1
if (-not $iscc) { throw '未找到 Inno Setup 6（ISCC.exe）。可用 winget install JRSoftware.InnoSetup 安装。' }

$installer = Join-Path $root 'installer'
$art = 'app.ico', 'wizard-164.bmp', 'wizard-246.bmp', 'wizard-328.bmp', 'wizard-small-55.bmp', 'wizard-small-83.bmp', 'wizard-small-110.bmp'
if ($art | Where-Object { -not (Test-Path -LiteralPath (Join-Path $installer $_)) }) {
  & (Join-Path $installer 'make-art.ps1') -OutDir $installer
}

# cargo reports progress on stderr; Windows PowerShell would turn that into errors.
Push-Location $root
$ErrorActionPreference = 'Continue'
try {
  & cargo build --release -p codex-usage-monitor
  if ($LASTEXITCODE -ne 0) { throw "cargo build 失败，退出码 $LASTEXITCODE" }
  $metadata = & cargo metadata --format-version 1 --no-deps
  if ($LASTEXITCODE -ne 0) { throw "cargo metadata 失败，退出码 $LASTEXITCODE" }
} finally {
  $ErrorActionPreference = 'Stop'
  Pop-Location
}
$targetDirectory = ($metadata | Out-String | ConvertFrom-Json).target_directory
$exe = Join-Path $targetDirectory 'release\codex-usage-monitor.exe'
if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) { throw "未找到构建结果：$exe" }

$stage = Join-Path ([IO.Path]::GetTempPath()) "CodexUsageMonitor-stage-$version-$PID"
if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
New-Item -ItemType Directory -Force -Path (Join-Path $stage 'fonts') | Out-Null
$files = @(
  $exe,
  (Join-Path $installer 'app.ico'),
  (Join-Path $root 'LICENSE'),
  (Join-Path $root 'NOTICE.md')
)
foreach ($file in $files) {
  if (-not (Test-Path -LiteralPath $file -PathType Leaf)) { throw "缺少安装文件：$file" }
  Copy-Item -LiteralPath $file -Destination $stage -Force
}
# The UI embeds subsets of OFL fonts; their licences ship alongside.
$fontLicenses = @(Get-ChildItem -LiteralPath (Join-Path $root 'ui\fonts') -Filter '*-OFL.txt' -File -ErrorAction SilentlyContinue)
if (-not $fontLicenses) { throw '缺少字体许可证：ui\fonts\*-OFL.txt' }
$fontLicenses | Copy-Item -Destination (Join-Path $stage 'fonts') -Force

try {
  & $iscc /Q "/DAppVersion=$version" "/DStageDir=$stage" @IsccArguments (Join-Path $installer 'codex-usage-monitor.iss')
  if ($LASTEXITCODE -ne 0) { throw "ISCC 失败，退出码 $LASTEXITCODE" }
} finally {
  Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue
}
# /F<name> and /O<dir> in IsccArguments rename or move the output; report whichever exe was written.
$name = ($IsccArguments | Where-Object { $_ -like '/F*' } | Select-Object -Last 1) -replace '^/F', ''
if (-not $name) { $name = "CodexUsageMonitorSetup-$version" }
$outputDirectory = ($IsccArguments | Where-Object { $_ -like '/O*' } | Select-Object -Last 1) -replace '^/O', ''
if (-not $outputDirectory) { $outputDirectory = Join-Path $root 'dist' }
$setup = Get-Item -LiteralPath (Join-Path $outputDirectory "$name.exe")
'installer: {0}  ({1:N1} MB)' -f $setup.FullName, ($setup.Length / 1MB)
