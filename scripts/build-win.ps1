param(
    [ValidateSet('Debug', 'Release')][string]$Configuration = 'Release',
    [switch]$Run,
    [switch]$Offline
)
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
. "$PSScriptRoot/windows-build-lock.ps1"
Push-Location $projectRoot
try {
    $buildLock = Enter-ViemBuildLock
    $timer = [System.Diagnostics.Stopwatch]::StartNew()
    $cargoArguments = @('build', '--locked')
    if ($Configuration -eq 'Release') { $cargoArguments += '--release' }
    if ($Offline) { $cargoArguments += '--offline' }
    & cargo @cargoArguments
    Write-Host ('Rust build took {0:F1}s' -f $timer.Elapsed.TotalSeconds)
    if ($LASTEXITCODE -ne 0) { throw 'Rust build failed.' }

    $executableDirectory = Join-Path $projectRoot "target/windows/Viem.Windows/bin/x64/$Configuration/net10.0-windows10.0.26100.0/win-x64"
    $dotnetArguments = @('build', 'src/win/Viem.Windows.csproj', '-c', $Configuration, '--nologo')
    if ($Configuration -eq 'Release') {
        # NativeAOT is a publish step. Keep the existing executable location so
        # launch scripts and user shortcuts run the native Release build.
        $dotnetArguments[0] = 'publish'
        $dotnetArguments += @('--output', $executableDirectory)
    }
    if ($Offline) { $dotnetArguments += '--no-restore' }
    $timer.Restart()
    & dotnet @dotnetArguments
    if ($LASTEXITCODE -ne 0) { throw 'Windows frontend build failed.' }
    $launcherArguments = @('publish', 'src/win/Blocking/BlockingViem.csproj', '-c', $Configuration, '--nologo', '--output', $executableDirectory)
    if ($Offline) { $launcherArguments += '--no-restore' }
    & dotnet @launcherArguments
    Write-Host ('Windows frontend and launcher build took {0:F1}s' -f $timer.Elapsed.TotalSeconds)
    if ($LASTEXITCODE -ne 0) { throw 'Blocking editor launcher build failed.' }
    $executable = Join-Path $executableDirectory 'Viem.exe'
    Write-Output $executable
}
finally { if ($buildLock) { $buildLock.Dispose() }; Pop-Location }
# Launch after restoring the caller's directory rather than the build directory.
if ($Run) { & $executable }
