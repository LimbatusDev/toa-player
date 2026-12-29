$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if (!$env:WINGET_CREATE_GITHUB_TOKEN) {
    Write-Output '::warning::Set WINGET_CREATE_GITHUB_TOKEN in the winget environment to submit. Manifests are available in windows-manifests.'
    exit 0
}

$version = $env:VERSION
$repo = 'microsoft/winget-pkgs'
$path = "manifests/l/Limbatus/Toa/$version"
$headers = @{ Authorization = "Bearer $env:WINGET_CREATE_GITHUB_TOKEN" }
$existing = Invoke-WebRequest -Uri "https://api.github.com/repos/$repo/contents/$path" -Headers $headers -SkipHttpErrorCheck
if ($existing.StatusCode -eq 200) {
    Write-Output "WinGet already lists Limbatus.Toa $version."
    exit 0
}
if ($existing.StatusCode -ne 404) { throw "Could not check WinGet: HTTP $($existing.StatusCode)" }

$query = [uri]::EscapeDataString("repo:$repo is:pr is:open in:title `"Limbatus.Toa`" `"$version`"")
$prs = Invoke-RestMethod -Uri "https://api.github.com/search/issues?q=$query" -Headers $headers
if ($prs.incomplete_results) { throw 'Incomplete WinGet pull request search' }
if ($prs.items | Where-Object { $_.title -match "\bLimbatus\.Toa\b.*\b$([regex]::Escape($version))(?![\d.])" }) {
    Write-Output "WinGet already has an open PR for Limbatus.Toa $version."
    exit 0
}

$tool = "$env:RUNNER_TEMP\wingetcreate.exe"
Invoke-WebRequest -Uri 'https://github.com/microsoft/winget-create/releases/download/v1.28.1.0/wingetcreate.exe' -OutFile $tool
if ((Get-FileHash $tool -Algorithm SHA256).Hash -ne '63d980ba79e97042395bd6eb5992c2db9e01e9e7a8a22958a95c288f27310413') {
    throw 'WinGetCreate checksum mismatch'
}
& $tool submit --no-open dist/manifests/winget
