# Starts a shell in the builder image. Set $env:KIDNEYOS_PLATFORM (e.g.
# linux/amd64) to select a platform other than the host's.
[CmdletBinding()]
Param()

$ProjectRoot = (Get-Item $PSScriptRoot).Parent.FullName

$Match = Select-String -Path (Join-Path $ProjectRoot "nix/flake.nix") `
  -Pattern '^\s*builderImage = "([^"]*)";' | Select-Object -First 1
if (-not $Match) {
  throw "couldn't find builderImage in nix/flake.nix"
}
$Image = $Match.Matches[0].Groups[1].Value

$PlatformFlags = @()
if ($env:KIDNEYOS_PLATFORM) {
  $PlatformFlags = @("--platform", $env:KIDNEYOS_PLATFORM)
}

docker run @PlatformFlags --rm -it `
  -v "${ProjectRoot}:/KidneyOS" `
  -w /KidneyOS `
  "${Image}:latest"
