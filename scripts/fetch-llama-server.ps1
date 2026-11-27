# Downloads the pinned llama.cpp server build into src-tauri/binaries (git-ignored).
# The Tauri bundle ships that folder, so installed apps need no separate download.
#   powershell -ExecutionPolicy Bypass -File scripts/fetch-llama-server.ps1 [-Flavor vulkan|cpu|cuda-12.4]
param([string]$Flavor = "vulkan")
$ErrorActionPreference = "Stop"
$Tag = "b12811"
$Assets = @{
  "vulkan"   = @{ Name = "llama-$Tag-bin-win-vulkan-x64.zip";    Sha = "97dfdec913525798762df030e638f62ede2c64e85346765e5570b2ba0d4bec8c" }
  "cpu"      = @{ Name = "llama-$Tag-bin-win-cpu-x64.zip";       Sha = "7316c7c0e1f6a35c46ed386d140a9854f49d2496a3a368ab38d2805da70c7b2d" }
  "cuda-12.4"= @{ Name = "llama-$Tag-bin-win-cuda-12.4-x64.zip"; Sha = "60987baab09c8f7ed6858bc85cd068ab03e9b6b2e181e27ceb043273bdb0ccfb" }
}
$a = $Assets[$Flavor]
if (-not $a) { throw "unknown flavor $Flavor" }
$root = Split-Path -Parent $PSScriptRoot
$dest = Join-Path $root "src-tauri\binaries"
$tmp = Join-Path ([IO.Path]::GetTempPath()) ("llama-" + [guid]::NewGuid())
New-Item -ItemType Directory -Force $tmp, $dest | Out-Null
$zip = Join-Path $tmp $a.Name
$url = "https://github.com/ggml-org/llama.cpp/releases/download/$Tag/$($a.Name)"
Write-Host "Downloading $url"
Invoke-WebRequest $url -OutFile $zip -UseBasicParsing
$got = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
if ($got -ne $a.Sha) { throw "SHA-256 mismatch: expected $($a.Sha), got $got" }
Expand-Archive $zip -DestinationPath $tmp\x -Force
$exe = Get-ChildItem $tmp\x -Recurse -Filter llama-server.exe | Select-Object -First 1
Copy-Item (Join-Path $exe.DirectoryName "*") $dest -Recurse -Force
Remove-Item $tmp -Recurse -Force
Write-Host "llama-server ($Flavor, $Tag) installed in $dest"
