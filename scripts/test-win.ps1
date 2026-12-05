param([switch]$NoBuild, [string[]]$Suite, [switch]$PointerInput, [switch]$Optimized, [switch]$NativeAot, [string]$ProfileDocument, [ValidateSet('drag', 'resize', 'page', 'scroll', 'thumb', 'roundtrip', 'preview', 'typing')][string]$ProfileScenario = 'drag', [string]$ProfileBase, [switch]$DisablePrelayout, [ValidateRange(1, 1000)][int]$ProfileIntervalMs = 16, [ValidateRange(-1, 30000)][int]$ProfileSettleMs = -1, [string]$ConfigFile, [string]$Executable, [ValidateRange(1, 1800)][int]$TimeoutSeconds = 600,
    [Parameter(DontShow)][int]$ValidationOwner)
$ErrorActionPreference = 'Stop'
if ($ProfileBase -and (!$ProfileDocument -or $ProfileScenario -notin @('typing', 'scroll', 'thumb', 'page', 'roundtrip'))) { throw '-ProfileBase requires -ProfileDocument and a typing, scroll, thumb, page, or roundtrip scenario.' }
$projectRoot = Split-Path -Parent $PSScriptRoot
. "$PSScriptRoot/windows-build-lock.ps1"
$testOutput = Join-Path $projectRoot $(if ($NativeAot) { 'target/windows-native-tests' } elseif ($Optimized) { 'target/windows-profile' } else { 'target/windows-tests' })
Push-Location $projectRoot
try {
    $buildLock = Enter-ViemBuildLock $ValidationOwner
    & python src/win/tools/generate_bindings.py --check
    if ($LASTEXITCODE -ne 0) { throw 'Generated ABI declarations differ from the C header.' }
    if (!$NoBuild) {
        # Keep diagnostics enabled in a separate output from the running editor.
        # Like macOS native tests, ordinary runs link the opt-level 1
        # native-test core; -Optimized and -NativeAot use shipping optimization.
        $rustProfile = if ($Optimized -or $NativeAot) { 'release' } else { 'native-test' }
        $timer = [System.Diagnostics.Stopwatch]::StartNew()
        & cargo build --locked --profile $rustProfile
        Write-Host ('Rust build took {0:F1}s' -f $timer.Elapsed.TotalSeconds)
        if ($LASTEXITCODE -ne 0) { throw "Rust $rustProfile build failed." }
        $testBuild = @('build', 'src/win/Viem.Windows.csproj', '-c', 'Debug', '--nologo', '-p:Optimize=true', "-p:RustProfile=$rustProfile")
        if ($NativeAot) {
            $testBuild[0] = 'publish'
            $testBuild += @('-p:PublishAot=true', '--output', $testOutput,
                "-p:BaseIntermediateOutputPath=$projectRoot/target/windows-native-tests-obj/",
                "-p:BaseOutputPath=$projectRoot/target/windows-native-tests-build/")
        } else { $testBuild += "-p:OutDir=$testOutput/" }
        $timer.Restart()
        & dotnet @testBuild
        if ($LASTEXITCODE -ne 0) { throw 'Windows test build failed.' }
        & dotnet publish src/win/Blocking/BlockingViem.csproj -c Debug --nologo --output $testOutput
        Write-Host ('Windows frontend and launcher build took {0:F1}s' -f $timer.Elapsed.TotalSeconds)
        if ($LASTEXITCODE -ne 0) { throw 'Blocking launcher test build failed.' }
    } else { Write-Host 'Reusing the Windows test build' }
    $testRoot = Join-Path $projectRoot 'target/windows-validation'
    New-Item -ItemType Directory -Path $testRoot -Force | Out-Null
    $reportPath = Join-Path $testRoot ('result-' + [Guid]::NewGuid().ToString('N') + '.json')
    $oldProfile = $env:VIEM_CONFIG_DIR
    $oldPerformanceDocument = $env:VIEM_PERF_DOCUMENT
    $oldPerformanceScenario = $env:VIEM_PERF_SCENARIO
    $oldPerformanceBase = $env:VIEM_PERF_BASE
    $oldPointerInput = $env:VIEM_TEST_POINTER_INPUT
    $oldPrelayout = $env:VIEM_TEST_DISABLE_PRELAYOUT
    $oldSettle = $env:VIEM_PERF_SETTLE_MS
    $oldInterval = $env:VIEM_PERF_INTERVAL_MS
    $oldSuites = $env:VIEM_TEST_SUITES
    $env:VIEM_TEST_SUITES = if ($Suite) { $Suite -join ',' } else { $null }
    $env:VIEM_TEST_DISABLE_PRELAYOUT = if ($DisablePrelayout) { '1' } else { $null }
    $env:VIEM_PERF_SETTLE_MS = "$ProfileSettleMs"
    $env:VIEM_PERF_INTERVAL_MS = "$ProfileIntervalMs"
    $env:VIEM_TEST_POINTER_INPUT = if ($PointerInput) { '1' } else { $null }
    $env:VIEM_PERF_SCENARIO = $ProfileScenario
    $env:VIEM_PERF_BASE = if ($ProfileBase) { (Resolve-Path -LiteralPath $ProfileBase).Path } else { $null }
    if ($ProfileDocument) { $env:VIEM_PERF_DOCUMENT = (Resolve-Path -LiteralPath $ProfileDocument).Path }
    $env:VIEM_CONFIG_DIR = $reportPath + '.profile'
    if ($ConfigFile) { New-Item -ItemType Directory -Path $env:VIEM_CONFIG_DIR -Force | Out-Null; Copy-Item -LiteralPath $ConfigFile -Destination (Join-Path $env:VIEM_CONFIG_DIR 'config.json') }
    try {
        if (!$Executable) { $Executable = Join-Path $testOutput 'Viem.exe' }
        $testTimer = [System.Diagnostics.Stopwatch]::StartNew()
        $process = Start-Process -FilePath $executable -ArgumentList @('--self-test', ('"' + $reportPath + '"')) -PassThru -WindowStyle Hidden
        if (!$process.WaitForExit($TimeoutSeconds * 1000)) {
            $process.Kill()
            if (!$process.WaitForExit(5000)) { throw 'Timed-out Windows test process did not exit after termination.' }
            $progressDetails = ''
            $progressPath = $reportPath + '.progress.json'
            if (Test-Path -LiteralPath $progressPath) {
                try {
                    $progress = Get-Content -LiteralPath $progressPath -Raw | ConvertFrom-Json
                    $progressDetails = " Last suite: $($progress.stage); $($progress.completedChecks) checks completed before it."
                } catch { $progressDetails = ' Progress sidecar could not be read.' }
            }
            throw "Windows integration tests timed out after $TimeoutSeconds seconds.$progressDetails Report: $reportPath"
        }
        Write-Host ('Windows test execution took {0:F1}s' -f $testTimer.Elapsed.TotalSeconds)
        if (!(Test-Path -LiteralPath $reportPath)) { throw "Windows app exited $($process.ExitCode) before writing a test report." }
        $report = Get-Content -LiteralPath $reportPath -Raw | ConvertFrom-Json
        if ($report.stages) {
            # Slowest stages first; select one with -Suite <name>.
            $report.stages | Sort-Object seconds -Descending | Select-Object -First 12 |
                Format-Table @{ Label = 'Stage'; Expression = { $_.name } }, @{ Label = 'Seconds'; Expression = { $_.seconds } }, checks, failed, strayWindows -AutoSize | Out-String | Write-Output
        }
        if ($report.slowestChecks) {
            # Each time covers the work since the previous check in its stage.
            $report.slowestChecks | Select-Object -First 8 |
                Format-Table @{ Label = 'Milliseconds'; Expression = { $_.milliseconds } }, @{ Label = 'Slowest checks'; Expression = { $_.name } } -AutoSize | Out-String -Width 200 | Write-Output
        }
        if (!$report.passed) { throw $report.error }
        if ($NativeAot -and !$ProfileDocument -and $report.nativeAot -ne $true) {
            throw 'The requested native UI checks ran in a managed executable.'
        }
        if ($ProfileDocument) { Write-Output "$ProfileScenario CPU benchmark completed. Report: $reportPath" }
        else { Write-Output "$($report.count) Windows integration checks passed in $([Math]::Round($testTimer.Elapsed.TotalSeconds, 1)) seconds. Report: $reportPath" }
    }
    finally { $env:VIEM_CONFIG_DIR = $oldProfile; $env:VIEM_PERF_DOCUMENT = $oldPerformanceDocument; $env:VIEM_PERF_SCENARIO = $oldPerformanceScenario; $env:VIEM_PERF_BASE = $oldPerformanceBase; $env:VIEM_TEST_POINTER_INPUT = $oldPointerInput; $env:VIEM_TEST_DISABLE_PRELAYOUT = $oldPrelayout; $env:VIEM_PERF_INTERVAL_MS = $oldInterval; $env:VIEM_PERF_SETTLE_MS = $oldSettle; $env:VIEM_TEST_SUITES = $oldSuites }
}
finally { if ($buildLock) { $buildLock.Dispose() }; Pop-Location }
