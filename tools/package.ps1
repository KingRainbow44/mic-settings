#Requires -Version 7.4

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Set-Location (Split-Path $PSScriptRoot)

$workspace = cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
$version = ($workspace.packages | Where-Object name -EQ 'mic-settings').version
$release = Join-Path $workspace.target_directory 'release'

$fetched = @(
    'onnxruntime.dll'
    'DirectML.dll'
    'onnxruntime-LICENSE.txt'
    'onnxruntime-ThirdPartyNotices.txt'
    'DirectML-LICENSE.txt'
    'DirectML-ThirdPartyNotices.txt'
).ForEach{ "tools/onnxruntime/$_" }

# A file that the program loads from its own folder goes here and into the README's list.
$files = @(
    "$release/mic-settings.exe"
    "$release/mic_settings_apo.dll"
    'crates/gpu/net/gpu_net.onnx'
    'src/mic-settings/assets/fonts/geist/OFL.txt'
    'crates/model/WEIGHTS-LICENSE.txt'
    'NOTICE'
) + $fetched

$readme = @"
mic-settings $version for Windows

mic-settings takes keyboard and mouse noise out of your microphone, for every app at once.
Windows itself runs the cleaning, on the microphone you have. No new device shows up, and you
change nothing in your apps.

Files in this folder:
  mic-settings.exe                   The program.
  mic_settings_apo.dll               The part that Windows runs. Keep it beside the program.
  gpu_net.onnx                       The network for the graphics card.
  onnxruntime.dll                    Runs that network. By Microsoft.
  DirectML.dll                       Brings it to the graphics card. By Microsoft.
  OFL.txt                            The licence of the fonts in the program, Geist and Geist Mono.
  DeepFilterNet-LICENSE.txt          The licence of the network that gpu_net.onnx was made from.
  onnxruntime-LICENSE.txt            The licence of onnxruntime.dll.
  onnxruntime-ThirdPartyNotices.txt  The licences of what is in it.
  DirectML-LICENSE.txt               The licence of DirectML.dll.
  DirectML-ThirdPartyNotices.txt     The licences of what is in it.
  LICENSE.txt                        The licence of mic-settings, MIT.
  WEIGHTS-LICENSE.txt                The licence of the trained networks. Not for commercial use.
  NOTICE                             Who made the parts that are not ours.
  README.txt                         This file.

BEFORE YOU INSTALL
- Unpack the whole zip into a folder. From inside the zip the program does not find its DLL.
- Do not use C:\Program Files\mic-settings as that folder. The install keeps its own copy of the
  DLL there, and the uninstall would delete yours with it.
- The microphone has to run at 48000 Hz. Any other rate is refused, and nothing is changed.
- All sound on this PC stops for a moment, also in calls and games. An app that uses the
  microphone then may need to stop and start it.
- The program is not signed, so Windows may warn you when you start it.
- If Windows refuses the DLL, the install lowers a protection of the Windows audio process for
  the whole PC (DisableProtectedAudioDG) and says so. The uninstall puts it back.

INSTALL
1. Double-click mic-settings.exe.
2. Pick your microphone at the top of the window.
3. Press "Install" under Setup, read what it changes, and press "Install" again.
4. Windows asks for permission. Say yes.

Or in a terminal that you opened as administrator, in this folder:
  .\mic-settings.exe install "part of the name of your microphone"
Without a name it installs nothing and lists the microphones that are plugged in. The FIFINE
K669 is called "USB PnP Audio Device" there.

You can close the window afterwards. The cleaning goes on without it.

USE THE GRAPHICS CARD
The processor does the work unless you turn on "Use the GPU" in the window. A larger network then
runs on the graphics card, in a second mic-settings.exe that Windows starts again when you sign
in. Turn it off and the graphics card is free at once.
- It needs a graphics card with DirectX 12, and gpu_net.onnx, onnxruntime.dll and DirectML.dll
  beside the program.
- onnxruntime.dll needs the Microsoft Visual C++ Redistributable for x64, which a new Windows
  may not have. Without it the window says that it cannot use a GPU on this PC. Nothing else
  needs it.

CHECK
  .\mic-settings.exe status
It names the microphone that the cleaning is on. It changes nothing and needs no administrator.

After an update of Windows or of the driver, or on another USB port, the cleaning can be gone.
The status then says so. Press "Repair" under Setup, or run this as administrator:
  .\mic-settings.exe repair

UNINSTALL
Press "Uninstall" under Setup, or run this as administrator:
  .\mic-settings.exe uninstall
All sound stops for a moment again. Then the plain microphone is back.

It puts back, from the backup that the install made:
- the effect that Windows had on the microphone before
- the protection of the Windows audio process, if the install lowered it
It leaves a value alone that another program changed after the install.
It turns "Use the GPU" off, so the second mic-settings.exe on the graphics card ends, and Windows
does not start it again. If one that another copy of mic-settings started does not end, it says so,
and you sign out of Windows to end it.
It deletes the DLL that the install copied to C:\Program Files\mic-settings.
It keeps your settings and profiles in %AppData%\mic-settings, and the last state of the sound
in C:\ProgramData\mic-settings. Delete both folders by hand if you do not want them.

THIS FOLDER
Once it is uninstalled you may delete this folder. The cleaning on the processor does not need the
folder either, but the graphics card does, and you need the program in it to change a setting, to
repair and to uninstall.
"@

if ((Test-Path $fetched) -contains $false) {
    ./tools/fetch-onnxruntime.ps1
}
cargo build --locked --release -j 4 -p mic-settings -p mic-settings-apo

$name = "mic-settings-$version-windows-x64"
$folder = "dist/$name"
Remove-Item -Recurse -Force $folder, "$folder.zip" -ErrorAction Ignore
New-Item -ItemType Directory $folder | Out-Null
Copy-Item $files $folder
Copy-Item train/LICENSE-DeepFilterNet "$folder/DeepFilterNet-LICENSE.txt"
Copy-Item LICENSE "$folder/LICENSE.txt"
Set-Content "$folder/README.txt" $readme
Compress-Archive $folder "$folder.zip"
Remove-Item -Recurse $folder

Write-Output "package: $((Get-Item "$folder.zip").FullName)"
