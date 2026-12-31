#Requires -Version 7.4

$ErrorActionPreference = 'Stop'

$packages = @(
    @{
        Name = 'microsoft.ml.onnxruntime.directml'
        Version = '1.24.4'
        Sha256 = '57e9f11b73437bef7a309496135d4c1f96b1a8e9ddba60013fa27bfc1d788681'
        Files = @{
            'runtimes/win-x64/native/onnxruntime.dll' = 'onnxruntime.dll'
            'LICENSE' = 'onnxruntime-LICENSE.txt'
            'ThirdPartyNotices.txt' = 'onnxruntime-ThirdPartyNotices.txt'
        }
    }
    @{
        Name = 'microsoft.ai.directml'
        Version = '1.15.4'
        Sha256 = '4e7cb7ddce8cf837a7a75dc029209b520ca0101470fcdf275c1f49736a3615b9'
        Files = @{
            'bin/x64-win/DirectML.dll' = 'DirectML.dll'
            'LICENSE.txt' = 'DirectML-LICENSE.txt'
            'ThirdPartyNotices.txt' = 'DirectML-ThirdPartyNotices.txt'
        }
    }
)

$folder = Join-Path $PSScriptRoot 'onnxruntime'
New-Item -ItemType Directory -Force $folder | Out-Null

foreach ($package in $packages) {
    $name, $version = $package.Name, $package.Version
    $download = New-TemporaryFile
    try {
        Invoke-WebRequest "https://api.nuget.org/v3-flatcontainer/$name/$version/$name.$version.nupkg" -OutFile $download
        $sha256 = (Get-FileHash $download -Algorithm SHA256).Hash
        if ($sha256 -ne $package.Sha256) {
            throw "$name $version is not the file we know: its SHA-256 is $sha256"
        }

        $archive = [IO.Compression.ZipFile]::OpenRead($download)
        try {
            foreach ($file in $package.Files.GetEnumerator()) {
                $entry = $archive.GetEntry($file.Key)
                if (-not $entry) {
                    throw "$name $version has no $($file.Key)"
                }
                [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, (Join-Path $folder $file.Value), $true)
            }
        } finally {
            $archive.Dispose()
        }
    } finally {
        Remove-Item $download
    }
}

Write-Output "onnxruntime: $folder"
