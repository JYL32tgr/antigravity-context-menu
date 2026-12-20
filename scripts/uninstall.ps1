<#
.SYNOPSIS
  Cleanly uninstalls Antigravity Smart Context Menu and removes its temporary lease files.
#>
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
$TargetDir = Join-Path $env:USERPROFILE '.gemini\config\plugins\context-menu'

Get-Process -Name 'context-menu-daemon' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 250

if (Test-Path -LiteralPath $TargetDir) {
  Remove-Item -LiteralPath $TargetDir -Recurse -Force
  Write-Host "已移除插件目录: $TargetDir" -ForegroundColor Green
} else {
  Write-Host "未找到插件目录: $TargetDir" -ForegroundColor DarkGray
}

Get-ChildItem -LiteralPath $env:TEMP -Filter 'agy-smart-context-menu-lease-*.json' -ErrorAction SilentlyContinue | ForEach-Object {
  Remove-Item -LiteralPath $_.FullName -Force -ErrorAction SilentlyContinue
  Write-Host "已清理临时租约: $($_.FullName)" -ForegroundColor DarkGray
}

Write-Host '卸载完成（重启 Antigravity 后彻底清理已注入的 DOM）。' -ForegroundColor Green
