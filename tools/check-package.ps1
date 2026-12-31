# usage: pwsh tools/check-package.ps1 <zip>
param([Parameter(Mandatory)][string] $Package)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true

$repository = Split-Path $PSScriptRoot
$helperFiles = @(
    "$repository/crates/gpu/net/gpu_net.onnx"
    "$repository/tools/onnxruntime/onnxruntime.dll"
    "$repository/tools/onnxruntime/DirectML.dll"
)

# Plays silence to the packaged helper until it answers, on files and an event of our own.
function Test-Helper([string] $Program, [string] $Folder) {
    # Keep in sync with crates/state/src/block.rs and crates/gpu/src/exchange.rs.
    $state = [uint32[]] @(
        0x5343494D, 2, 208, 2
        0, 1, 1, 1, 0x3F800000, 1, 0x42A00000, 0
        0x42F00000, 0, 0x3F333333, 0x43C80000, 0, 0x3F800000
        0x453B8000, 0, 0x3F800000, 0x45FA0000, 0, 0x3F333333
        0, 0xC1900000u, 0x40400000, 0x40A00000, 0x42F00000, 0
        0xBF800000u, 0, 1
    ) + [uint32[]]::new(19)
    $gpuEnabledAt = 4 * 32
    $trade = [uint32[]]::new(15472 / 4)
    $trade[0], $trade[1], $trade[2] = 0x4743494D, 1, 15472
    $requestsAt, $requestBytes, $answersAt, $answerBytes = 16, 1936, 7760, 1928

    $stateFile, $gpuFile = "$Folder/state.bin", "$Folder/gpu.bin"
    [IO.File]::WriteAllBytes($stateFile, [byte[]] $state.ForEach{ [BitConverter]::GetBytes($_) })
    [IO.File]::WriteAllBytes($gpuFile, [byte[]] $trade.ForEach{ [BitConverter]::GetBytes($_) })
    $eventName = "Global\mic-settings-check-$PID"
    $event = [Threading.EventWaitHandle]::new($false, 'AutoReset', $eventName)
    $stream = [IO.File]::Open($gpuFile, 'Open', 'ReadWrite', 'ReadWrite')
    $map = [IO.MemoryMappedFiles.MemoryMappedFile]::CreateFromFile($stream, [NullString]::Value, 0, 'ReadWrite', 'None', $false)
    $view = $map.CreateViewAccessor()

    $start = [Diagnostics.ProcessStartInfo]::new($Program)
    $start.RedirectStandardError = $true
    foreach ($argument in 'gpu-helper', '--state-file', $stateFile, '--event', $eventName) {
        $start.ArgumentList.Add($argument)
    }
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $helper = [Diagnostics.Process]::Start($start)
    $hasAnswer = { (0..3).Where{ $view.ReadUInt64($answersAt + $_ * $answerBytes) }.Count -gt 0 }
    $number = 0
    try {
        # The first frame that the helper takes gets no answer, the ones after it do.
        while (-not (& $hasAnswer) -and -not $helper.WaitForExit(20)) {
            $number++
            $view.Write($requestsAt + $number % 4 * $requestBytes, [uint64] $number)
            $event.Set() | Out-Null
            if ($clock.Elapsed.TotalSeconds -gt 60) {
                throw 'the GPU helper runs, but it does not answer'
            }
        }
        if (& $hasAnswer) {
            $switch = [IO.File]::Open($stateFile, 'Open', 'Write', 'ReadWrite')
            $switch.Position = $gpuEnabledAt
            $switch.WriteByte(0)
            $switch.Dispose()
            if (-not $helper.WaitForExit(5000) -or $helper.ExitCode -ne 0) {
                throw 'the GPU helper does not end when its switch goes off'
            }
            return 'the GPU helper finds its files, answers and ends with its switch'
        }

        $words = $helper.StandardError.ReadToEnd().Trim()
        $names = @('gpu_net.onnx', 'onnxruntime.dll', 'DirectML.dll').Where{
            # Without its path it's also in the texts of errors that aren't about files.
            $words.Contains((Join-Path (Split-Path $Program) $_))
        }
        # A runner of GitHub has no graphics card, so there it only has to get past its files.
        if ($env:CI -and $helper.ExitCode -eq 5 -and -not $names) {
            return "the GPU helper loads its files, and there is no usable graphics card: $words"
        }
        throw "the GPU helper ended with code $($helper.ExitCode): $words"
    } finally {
        if (-not $helper.HasExited) {
            $helper.Kill()
            $helper.WaitForExit()
        }
        $view.Dispose()
        $map.Dispose()
        $stream.Dispose()
        $event.Dispose()
    }
}

$scratch = Join-Path ([IO.Path]::GetTempPath()) "mic-settings-check-$PID"
try {
    Expand-Archive $Package $scratch
    $folder = Join-Path $scratch (Split-Path $Package -LeafBase)
    $readme = Get-Content -Raw "$folder/README.txt"

    $list = [regex]::Match($readme, '(?m)^Files in this folder:\r?\n(  .*\r?\n)+').Value
    $named = [regex]::Matches($list, '(?m)^  (\S+)').ForEach{ Join-Path $folder $_.Groups[1].Value }
    $found = (Get-ChildItem -Recurse -Force -File $scratch).FullName
    $different = Compare-Object @($named) @($found)
    if ($different) {
        throw "not both in the README and in the package: $($different.InputObject -join ', ')"
    }
    Write-Output "check: $($found.Count) files, the same as in the README"

    $program = "$folder/mic-settings.exe"
    $library = 'mic_settings_apo.dll'
    # It's the name that an install looks for beside the program.
    $text = [Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes($program))
    if (-not $text.Contains($library)) {
        throw "the program does not look for $library"
    }
    if ($text.Contains('VCRUNTIME140')) {
        throw 'the program needs VCRUNTIME140.dll, which a fresh Windows may not have'
    }
    $handle = [Runtime.InteropServices.NativeLibrary]::Load("$folder/$library")
    $export = [Runtime.InteropServices.NativeLibrary]::GetExport($handle, 'DllGetClassObject')
    Add-Type 'using System; public delegate int GetClass(ref Guid id, ref Guid type, out IntPtr made);'
    $getClass = [Runtime.InteropServices.Marshal]::GetDelegateForFunctionPointer($export, [GetClass])
    # Keep in sync with 'CLASS_ID' in crates/apo/src/class.rs.
    $classId = [guid] '661320b1-153c-4dc2-aeb0-07066aa0156e'
    $factoryType = [guid] '00000001-0000-0000-c000-000000000046'
    $factory = [IntPtr]::Zero
    $answer = $getClass.Invoke([ref] $classId, [ref] $factoryType, [ref] $factory)
    [Runtime.InteropServices.NativeLibrary]::Free($handle)
    if ($answer -ne 0) {
        throw ('{0} does not know our class: 0x{1:X8}' -f $library, $answer)
    }
    Write-Output "check: $library loads and knows our class, and the program holds its name"

    # A helper that finds no graphics card can't tell whether the network or a DLL is any good.
    foreach ($source in $helperFiles) {
        $packaged = Join-Path $folder (Split-Path $source -Leaf)
        if ((Get-FileHash $packaged).Hash -ne (Get-FileHash $source).Hash) {
            throw "$packaged is not the same as $source"
        }
    }
    Write-Output 'check: the network and its DLLs are the ones of this repository'

    $helperFolder = Join-Path $scratch 'helper'
    New-Item -ItemType Directory $helperFolder | Out-Null
    Write-Output "check: $(Test-Helper $program $helperFolder)"

    Write-Output 'check: mic-settings status'
    & $program status
} finally {
    Remove-Item -Recurse -Force $scratch -ErrorAction Ignore
}

Write-Output 'check: passed'
