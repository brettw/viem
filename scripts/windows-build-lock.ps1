# Match validation_support.py's Windows byte lock and owner metadata.
$viemBuildLockPath = Join-Path $PSScriptRoot '../target/validation/build.lock'

function Read-ViemBuildOwner($stream) {
    $stream.Position = 1
    $reader = [System.IO.StreamReader]::new($stream, [System.Text.Encoding]::UTF8, $false, 1024, $true)
    try { $reader.ReadToEnd() }
    finally { $reader.Dispose() }
}

function Enter-ViemBuildLock([int]$ValidationOwner = 0) {
    $timer = [System.Diagnostics.Stopwatch]::StartNew()
    [void][System.IO.Directory]::CreateDirectory([System.IO.Path]::GetDirectoryName($viemBuildLockPath))
    $stream = [System.IO.File]::Open($viemBuildLockPath, 'OpenOrCreate', 'ReadWrite', 'ReadWrite')
    try {
        if ($ValidationOwner) {
            $held = $false
            try { $stream.Lock(0, 1) }
            catch [System.IO.IOException] { $held = $true }
            $owner = Read-ViemBuildOwner $stream | ConvertFrom-Json
            if (!$held -or $owner.pid -ne $ValidationOwner) { throw 'The validator does not own this checkout build lock.' }
            Write-Host "Build lock held by validator PID $ValidationOwner"
            $stream.Dispose()
            return
        }
        $announced = $false
        while ($true) {
            try { $stream.Lock(0, 1); break }
            catch [System.IO.IOException] {
                if (!$announced) {
                    Write-Host "Waiting for build owner $(Read-ViemBuildOwner $stream)"
                    $announced = $true
                }
                if ($timer.Elapsed.TotalSeconds -ge 60) { throw "Build lock unavailable after 60s at $viemBuildLockPath" }
                Start-Sleep -Milliseconds 100
            }
        }
        $owner = @{ pid = $PID } | ConvertTo-Json -Compress
        $bytes = [System.Text.Encoding]::UTF8.GetBytes($owner)
        $stream.Position = 1
        $stream.Write($bytes, 0, $bytes.Length)
        $stream.SetLength($stream.Position)
        $stream.Flush()
        Write-Host ('Build lock acquired in {0:F3}s' -f $timer.Elapsed.TotalSeconds)
        return $stream
    }
    catch {
        $stream.Dispose()
        throw
    }
}
