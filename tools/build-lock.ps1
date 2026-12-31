$ErrorActionPreference = 'Stop'

# '$args' splits '-a:b' in two, so we read the untouched command line.
$commandLine = [Environment]::GetCommandLineArgs()
$scriptIndex = [Array]::FindIndex($commandLine, [Predicate[string]] { $args[0] -like '*build-lock.ps1' })
$command = $commandLine | Select-Object -Skip ($scriptIndex + 1) -First 1
$arguments = @($commandLine | Select-Object -Skip ($scriptIndex + 2))
if ($scriptIndex -lt 0 -or -not $command) {
    [Console]::Error.WriteLine('usage: pwsh tools/build-lock.ps1 <command> [arguments...]')
    exit 2
}

$program = Get-Command $command -CommandType Application, ExternalScript -TotalCount 1
$start = [Diagnostics.ProcessStartInfo]::new($program.Source)
if ($program.CommandType -eq 'ExternalScript') {
    $start.FileName = [Environment]::ProcessPath
    $arguments = @('-NoProfile', '-File', $program.Source) + $arguments
}
foreach ($argument in $arguments) {
    $start.ArgumentList.Add($argument)
}

$mutex = [Threading.Mutex]::new($false, 'Global\mic-settings-build')
try {
    if (-not $mutex.WaitOne(0)) {
        [Console]::Error.WriteLine('build-lock: waiting for another build to finish')
        # Ctrl+C can't interrupt one endless wait, so we wait in short ones.
        while (-not $mutex.WaitOne(500)) {}
    }
} catch [Threading.AbandonedMutexException] {
    # The last holder was killed, and the lock is already ours.
}

try {
    $process = [Diagnostics.Process]::Start($start)
    $process.WaitForExit()
} finally {
    $mutex.ReleaseMutex()
}

exit $process.ExitCode
