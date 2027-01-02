#Requires -Version 7.4
param([Parameter(Mandatory)][string]$Version)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true

# The Store requires a nonzero major and reserves the fourth field.
if ($Version -notmatch '^[0-9]+\.[0-9]+\.[0-9]+$') { throw "Expected MAJOR.MINOR.PATCH: $Version" }
$release = [version]$Version
if ($release.Major -ge 65535 -or $release.Minor -gt 65535 -or $release.Build -gt 65535) {
    throw "Version out of MSIX range: $Version"
}
$storeVersion = [version]::new($release.Major + 1, $release.Minor, $release.Build, 0)

$sdk = "${env:ProgramFiles(x86)}\Windows Kits\10\bin"
$makeAppx = Get-ChildItem "$sdk\10.*\x64\makeappx.exe" |
    Sort-Object { [version]$_.Directory.Parent.Name } -Descending | Select-Object -First 1
if (!$makeAppx) { throw 'Install the Windows SDK with MakeAppx.exe' }
$template = Get-Content -Raw "$PSScriptRoot/AppxManifest.xml.in"
$checksums = Get-Content dist/SHA256SUMS
$bundle = "$PWD/dist/Toa-$Version-windows.msixbundle"
$work = [IO.Directory]::CreateTempSubdirectory('toa-msix-')
try {
    $packages = New-Item -ItemType Directory "$work/packages"
    $assets = New-Item -ItemType Directory "$work/Assets"
    Add-Type -AssemblyName System.Drawing
    $icon = [Drawing.Image]::FromFile("$PWD/assets/branding/toa-icon.png")
    try {
        $logos = @{ StoreLogo = 50; Square44x44Logo = 44; Square150x150Logo = 150 }
        foreach ($name in $logos.Keys) {
            $size = $logos[$name]
            $bitmap = [Drawing.Bitmap]::new($icon, $size, $size)
            try { $bitmap.Save("$assets/$name.png", [Drawing.Imaging.ImageFormat]::Png) }
            finally { $bitmap.Dispose() }
        }
    } finally { $icon.Dispose() }

    $machines = @{ x64 = 'Amd64'; arm64 = 'Arm64' }
    foreach ($arch in 'x64', 'arm64') {
        $name = "Toa-$Version-windows-$arch"
        $zip = Get-Item "dist/$name.zip"
        $hash = (Get-FileHash $zip.FullName -Algorithm SHA256).Hash
        if ($checksums -notcontains "$hash  $name.zip") { throw "Missing or invalid checksum for $name.zip" }
        $stage = "$work/$arch"
        # Only ship the three expected files, even if a future ZIP adds other tools.
        [IO.Directory]::CreateDirectory($stage) | Out-Null
        $archive = [IO.Compression.ZipFile]::OpenRead($zip.FullName)
        try {
            foreach ($file in 'toa.exe', 'LICENSE', 'THIRD-PARTY-NOTICES') {
                $entry = $archive.GetEntry($file)
                if (!$entry.Length) { throw "Missing or empty file: $arch/$file" }
                [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, "$stage/$file")
            }
        } finally { $archive.Dispose() }

        # Check the actual PE header and version resource before labelling the package.
        $exe = Get-Item "$stage/toa.exe"
        $pe = [Reflection.PortableExecutable.PEReader]::new($exe.OpenRead())
        try {
            if ($pe.PEHeaders.CoffHeader.Machine.ToString() -ne $machines[$arch]) {
                throw "Wrong executable architecture in $name.zip"
            }
        } finally { $pe.Dispose() }
        if ($exe.VersionInfo.FileVersion -ne $Version) { throw "Wrong executable version in $name.zip" }

        Copy-Item $assets.FullName "$stage/Assets" -Recurse
        $template.Replace('@VERSION@', $storeVersion.ToString()).Replace('@ARCH@', $arch) |
            Set-Content -Encoding utf8NoBOM "$stage/AppxManifest.xml"
        & $makeAppx.FullName pack /d $stage /p "$packages/$name.msix"
    }

    & $makeAppx.FullName bundle /d $packages.FullName /bv $storeVersion.ToString() /p $bundle /o
    & $makeAppx.FullName unbundle /p $bundle /d "$work/check"
    foreach ($package in Get-ChildItem "$packages/*.msix") {
        $extracted = Get-FileHash "$work/check/$($package.Name)"
        if ($extracted.Hash -ne (Get-FileHash $package.FullName).Hash) {
            throw "Bundle does not contain the original $($package.Name)"
        }
    }
    Write-Output "Verified $bundle (Store version $storeVersion)"
} finally {
    Remove-Item -Recurse -Force -LiteralPath $work.FullName
}
