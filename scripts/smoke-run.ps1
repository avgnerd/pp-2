#!/usr/bin/env pwsh
<#
.SYNOPSIS
  Launches the built HentaiPaw Downloader executable and verifies the shell
  contract: startup, per-data-root single-instance lock, WebView2 data directory
  and the hardened smoke/test environment overrides.

.DESCRIPTION
  Uses only child-process environment overrides; nothing global is changed and
  only processes started by this script are stopped.

  * LOCALAPPDATA            standard Windows per-user app data location. Setting
                            it for the child isolates the data root
                            (<LOCALAPPDATA>\hentaipaw-downloader) and its
                            WebView2 profile (<data root>\ui) from the real user.
  * HENTAIPAW_SITE_BASE_URL smoke-only override; the app accepts loopback URLs
                            only (127.0.0.1, ::1, localhost). Here it points at
                            scripts/fixture-server.mjs so the live site is never
                            contacted. Remote values are refused at startup.
  * HENTAIPAW_DOWNLOAD_ROOT smoke-only override; the app accepts only absolute
                            paths inside the OS temp directory. The released
                            app's default remains <Downloads>\HentaiPaw Downloader.
  * WEBVIEW2_USER_DATA_FOLDER is set to a conflicting path for the first
                            instance. The app must remove this inherited WebView2
                            override at process start so the profile stays under
                            the locked data root (<data root>\ui).

  This script does not install anything and does not run the NSIS installer.
#>
[CmdletBinding()]
param(
  [string]$ExePath = '',
  [int]$FixturePort = 0,
  [int]$TimeoutSeconds = 90,
  [switch]$KeepTemp
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $ExePath) {
  $ExePath = Join-Path $repoRoot 'target/release/hentaipaw-downloader.exe'
}
if (-not (Test-Path -LiteralPath $ExePath -PathType Leaf)) {
  throw "Built executable not found: $ExePath. Build it first (tauri build or cargo build --release)."
}
$ExePath = (Resolve-Path -LiteralPath $ExePath).Path

$fixtureScript = Join-Path $PSScriptRoot 'fixture-server.mjs'
if (-not (Test-Path -LiteralPath $fixtureScript -PathType Leaf)) {
  throw "Fixture server script not found: $fixtureScript"
}
$node = (Get-Command node -ErrorAction Stop).Source

$tempRoot = Join-Path ([System.IO.Path]::GetTempPath()) ('hentaipaw-smoke-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $tempRoot | Out-Null

$localA = Join-Path $tempRoot 'localappdata-a'
$downloadsA = Join-Path $tempRoot 'downloads-a'
$localB = Join-Path $tempRoot 'localappdata-b'
$downloadsB = Join-Path $tempRoot 'downloads-b'
$localC = Join-Path $tempRoot 'localappdata-c'
$downloadsC = Join-Path $tempRoot 'downloads-c'
$localD = Join-Path $tempRoot 'localappdata-d'
$localE = Join-Path $tempRoot 'localappdata-e'
$downloadsE = Join-Path $tempRoot 'downloads-e'
$outsideDownloadRoot = Join-Path $repoRoot '.tmp\smoke-outside-download-root'
$conflictingWebViewProfile = Join-Path $tempRoot 'conflicting-webview-profile'

$stateFile = Join-Path $tempRoot 'fixture-state.json'
$requestsFile = Join-Path $tempRoot 'fixture-requests.json'

$tracked = [System.Collections.Generic.List[System.Diagnostics.Process]]::new()

function New-AppProcess {
  param(
    [string]$Exe,
    [string]$LocalAppData,
    [string]$DownloadRoot,
    [string]$SiteBase,
    [string]$WebView2UserDataFolder = ''
  )
  $psi = [System.Diagnostics.ProcessStartInfo]::new()
  $psi.FileName = $Exe
  $psi.UseShellExecute = $false
  $psi.WorkingDirectory = Split-Path -Parent $Exe
  $psi.Environment['LOCALAPPDATA'] = $LocalAppData
  $psi.Environment['HENTAIPAW_DOWNLOAD_ROOT'] = $DownloadRoot
  $psi.Environment['HENTAIPAW_SITE_BASE_URL'] = $SiteBase
  if ($WebView2UserDataFolder) {
    $psi.Environment['WEBVIEW2_USER_DATA_FOLDER'] = $WebView2UserDataFolder
  }
  return [System.Diagnostics.Process]::Start($psi)
}

function Stop-TrackedProcess {
  param(
    [System.Diagnostics.Process]$Process,
    [switch]$Graceful
  )
  if ($null -eq $Process) { return }
  try {
    if ($Process.HasExited) { return }
    if ($Graceful) {
      try { [void]$Process.CloseMainWindow() } catch { }
      if ($Process.WaitForExit(8000)) { return }
    }
    try { $Process.Kill($true) } catch { try { $Process.Kill() } catch { } }
    [void]$Process.WaitForExit(5000)
  } catch { }
}

function Wait-AppReady {
  param(
    [System.Diagnostics.Process]$Process,
    [string]$LocalAppData,
    [string]$DownloadRoot,
    [string]$Label
  )
  $dataRoot = Join-Path $LocalAppData 'hentaipaw-downloader'
  $uiDir = Join-Path $dataRoot 'ui'
  $webviewDir = Join-Path $uiDir 'EBWebView'
  $lockFile = Join-Path $dataRoot '.instance.lock'
  $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
  $sawData = $false
  $sawWebview = $false
  $sawWindow = $false
  $sawLock = $false
  $title = ''

  while ((Get-Date) -lt $deadline) {
    if ($Process.HasExited) {
      throw "$Label exited early with code $($Process.ExitCode) while waiting to become ready"
    }
    $sawData = Test-Path -LiteralPath $dataRoot
    $sawWebview = Test-Path -LiteralPath $webviewDir
    $sawLock = Test-Path -LiteralPath $lockFile
    $live = Get-Process -Id $Process.Id -ErrorAction SilentlyContinue
    if ($live) { $title = [string]$live.MainWindowTitle }
    $sawWindow = ($title -like '*HentaiPaw Downloader*')
    # The download root is not created at startup: a saved setting may point
    # at an unavailable drive, and the app must still start in that state.
    if ($sawData -and $sawWebview -and $sawLock -and $sawWindow) {
      return [pscustomobject]@{
        Process = $Process
        DataRoot = $dataRoot
        WebView2Dir = $webviewDir
        DownloadRoot = $DownloadRoot
        WindowTitle = $title
      }
    }
    Start-Sleep -Milliseconds 250
  }
  throw "$Label did not become ready within $TimeoutSeconds s (dataRoot=$sawData webview2=$sawWebview lock=$sawLock window=$sawWindow title='$title')"
}

function Assert-RejectedStartup {
  param(
    [string]$Label,
    [string]$LocalAppData,
    [string]$DownloadRoot,
    [string]$SiteBase
  )
  $process = New-AppProcess -Exe $ExePath -LocalAppData $LocalAppData -DownloadRoot $DownloadRoot -SiteBase $SiteBase
  $tracked.Add($process)
  if (-not $process.WaitForExit(15000)) {
    Stop-TrackedProcess -Process $process
    throw "$Label was not refused within 15 s"
  }
  if ($process.ExitCode -ne 1) {
    throw "$Label exited with $($process.ExitCode); expected exit code 1 for a rejected configuration"
  }
  $dataRoot = Join-Path $LocalAppData 'hentaipaw-downloader'
  if (Test-Path -LiteralPath $dataRoot) {
    throw "$Label created a data root despite the rejected configuration: $dataRoot"
  }
  Write-Host "[ok] $Label refused with exit code 1"
}

$fixture = $null
$first = $null
$second = $null
$third = $null
$success = $false

try {
  # 1. Start the loopback fixture server and read the port it chose.
  $fixturePsi = [System.Diagnostics.ProcessStartInfo]::new()
  $fixturePsi.FileName = $node
  $fixturePsi.UseShellExecute = $false
  $fixturePsi.WorkingDirectory = $repoRoot
  foreach ($argument in @($fixtureScript, '--port', "$FixturePort", '--state-file', $stateFile, '--requests-file', $requestsFile)) {
    [void]$fixturePsi.ArgumentList.Add($argument)
  }
  $fixturePsi.RedirectStandardOutput = $true
  $fixturePsi.RedirectStandardError = $true
  $fixture = [System.Diagnostics.Process]::Start($fixturePsi)
  $tracked.Add($fixture)
  $fixtureOutTask = $fixture.StandardOutput.ReadToEndAsync()
  $fixtureErrTask = $fixture.StandardError.ReadToEndAsync()

  $fixtureDeadline = (Get-Date).AddSeconds(20)
  while (-not (Test-Path -LiteralPath $stateFile)) {
    if ($fixture.HasExited) {
      $errorText = if ($fixtureErrTask.IsCompleted) { $fixtureErrTask.Result } else { '' }
      throw "Fixture server exited early with code $($fixture.ExitCode): $errorText"
    }
    if ((Get-Date) -gt $fixtureDeadline) {
      throw 'Timed out waiting for the fixture server state file'
    }
    Start-Sleep -Milliseconds 100
  }
  $fixtureState = Get-Content -LiteralPath $stateFile -Raw | ConvertFrom-Json
  $siteBase = [string]$fixtureState.baseUrl
  if ($siteBase -notmatch '^http://127\.0\.0\.1:\d+$') {
    throw "Fixture server did not expose a loopback base URL: $siteBase"
  }
  Write-Host "[ok] fixture server listening on $siteBase"

  # 2. First instance: data root + WebView2 directory under it + window + lock.
  $first = New-AppProcess -Exe $ExePath -LocalAppData $localA -DownloadRoot $downloadsA -SiteBase $siteBase -WebView2UserDataFolder $conflictingWebViewProfile
  $tracked.Add($first)
  $firstReady = Wait-AppReady -Process $first -LocalAppData $localA -DownloadRoot $downloadsA -Label 'first instance'
  Write-Host "[ok] first instance ready: window='$($firstReady.WindowTitle)'"
  Write-Host "     data root:        $($firstReady.DataRoot)"
  Write-Host "     WebView2 dir:     $($firstReady.WebView2Dir)"
  Write-Host "     download root:    $($firstReady.DownloadRoot)"
  if (Test-Path -LiteralPath $downloadsA) {
    throw "startup created the download root before any Download Job: $downloadsA"
  }
  Write-Host '[ok] startup did not create the download root'
  if (Test-Path -LiteralPath $conflictingWebViewProfile) {
    throw "inherited WEBVIEW2_USER_DATA_FOLDER was used: $conflictingWebViewProfile exists"
  }
  Write-Host '[ok] inherited WEBVIEW2_USER_DATA_FOLDER was ignored; the WebView2 profile stayed under the data root'

  # 3. A second instance on the same data root must exit with code 2 and leave
  #    the first instance (and its window) untouched.
  $second = New-AppProcess -Exe $ExePath -LocalAppData $localA -DownloadRoot $downloadsA -SiteBase $siteBase
  $tracked.Add($second)
  $secondWatch = [System.Diagnostics.Stopwatch]::StartNew()
  $secondExited = $second.WaitForExit(20000)
  $secondWatch.Stop()
  if (-not $secondExited) {
    throw 'second instance on the same data root did not exit within 20 s'
  }
  if ($second.ExitCode -ne 2) {
    throw "second instance exited with $($second.ExitCode); expected 2 (EXIT_ALREADY_RUNNING)"
  }
  Start-Sleep -Milliseconds 500
  $first.Refresh()
  if ($first.HasExited) {
    throw 'second instance disturbed the first instance (first process exited)'
  }
  $firstLive = Get-Process -Id $first.Id -ErrorAction SilentlyContinue
  if ($null -eq $firstLive -or $firstLive.MainWindowTitle -notlike '*HentaiPaw Downloader*') {
    throw "first instance window changed after the second launch: '$($firstLive.MainWindowTitle)'"
  }
  Write-Host "[ok] second instance on the same data root exited with code 2 in $([math]::Round($secondWatch.Elapsed.TotalSeconds, 2)) s; first window untouched"

  # 4. An instance on another data root runs alongside the first.
  $third = New-AppProcess -Exe $ExePath -LocalAppData $localB -DownloadRoot $downloadsB -SiteBase $siteBase
  $tracked.Add($third)
  $thirdReady = Wait-AppReady -Process $third -LocalAppData $localB -DownloadRoot $downloadsB -Label 'other-root instance'
  $first.Refresh()
  if ($first.HasExited) {
    throw 'the other-root instance disturbed the first instance'
  }
  Write-Host "[ok] instance on another data root ran alongside: $($thirdReady.DataRoot)"

  Stop-TrackedProcess -Process $third -Graceful
  Start-Sleep -Milliseconds 500
  $first.Refresh()
  if ($first.HasExited) {
    throw 'first instance exited when the other-root instance stopped'
  }
  Write-Host '[ok] other-root instance exited; first instance still running'

  # 5. The smoke overrides are deliberately narrow: remote site origins and
  #    download roots outside the OS temp directory must be refused at startup.
  Assert-RejectedStartup -Label 'remote HENTAIPAW_SITE_BASE_URL override' -LocalAppData $localC -DownloadRoot $downloadsC -SiteBase 'https://example.com/'
  Assert-RejectedStartup -Label 'HENTAIPAW_DOWNLOAD_ROOT outside the OS temp directory' -LocalAppData $localD -DownloadRoot $outsideDownloadRoot -SiteBase $siteBase
  Assert-RejectedStartup -Label 'non-origin loopback HENTAIPAW_SITE_BASE_URL override' -LocalAppData $localE -DownloadRoot $downloadsE -SiteBase 'http://127.0.0.1:48777/articles/not-an-origin'
  if (Test-Path -LiteralPath $outsideDownloadRoot) {
    throw "outside-temp download root was created: $outsideDownloadRoot"
  }

  $requestCount = 0
  if (Test-Path -LiteralPath $requestsFile) {
    $requestLog = Get-Content -LiteralPath $requestsFile -Raw | ConvertFrom-Json
    $requestCount = @($requestLog.requests).Count
  }
  Write-Host "[info] fixture server observed $requestCount request(s) from the app"

  $success = $true
  Write-Host 'SMOKE OK'
}
finally {
  foreach ($process in @($third, $second, $first, $fixture)) {
    Stop-TrackedProcess -Process $process -Graceful
  }
  if ($success -and -not $KeepTemp) {
    Remove-Item -LiteralPath $tempRoot -Recurse -Force -ErrorAction SilentlyContinue
  } else {
    Write-Host "Temp root kept: $tempRoot"
  }
}
