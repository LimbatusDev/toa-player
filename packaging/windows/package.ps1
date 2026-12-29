param([Parameter(Mandatory)][ValidateSet('x64', 'arm64')][string]$Arch)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$target = if ($Arch -eq 'arm64') { 'aarch64-pc-windows-msvc' } else { 'x86_64-pc-windows-msvc' }
$metadata = cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
$version = ($metadata.packages | Where-Object name -eq 'toa').version
if ($version -notmatch '^\d+\.\d+\.\d+$') { throw "Unexpected version: $version" }

New-Item -ItemType Directory -Force dist | Out-Null
$sdk = "${env:ProgramFiles(x86)}\Windows Kits\10\bin"
$rc = Get-ChildItem "$sdk\10.*\x64\rc.exe" | Sort-Object FullName -Descending | Select-Object -First 1
if (!$rc) { throw 'Windows SDK resource compiler not found' }
$resource = "$PWD\dist\toa.res"
$template = Get-Content -Raw packaging/windows/toa.rc.in
$template.Replace('@VERSION@', $version).Replace('@VERSION_NUMBERS@', $version.Replace('.', ',')) |
    Set-Content -Encoding ascii dist/toa.rc
& $rc.FullName /nologo /fo $resource dist/toa.rc

rustup target add $target
# Include the MSVC runtime so the installer and ZIP work on a clean Windows PC.
cargo --config "target.$target.rustflags=['-Ctarget-feature=+crt-static']" rustc `
    --locked --release --target $target -p toa --bin toa -- -C "link-arg=$resource"
Copy-Item "$($metadata.target_directory)\$target\release\toa.exe" dist/toa.exe

$name = "Toa-$version-windows-$Arch"
Compress-Archive -Path dist/toa.exe, LICENSE, THIRD-PARTY-NOTICES -DestinationPath "dist/$name.zip" -Force
$iscc = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
& $iscc /Qp "/DToaVersion=$version" "/DToaArch=$Arch" packaging/windows/toa.iss
