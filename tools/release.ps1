# Builds the release app, then the installer that embeds it, and writes dist\Scuttle-Setup.exe + its SHA-256
# and dist\update.json (version + daemon protocol, read by the in-app updater).
# Publishing also attaches the Linux download, built and tested by the "Linux" workflow for the same commit, and LICENSE and THIRD-PARTY-NOTICES.md, whose notices must accompany the binaries.
#
#   tools\release.ps1             build only (any branch; use this on `sit` to test an installer)
#   tools\release.ps1 -Publish    also tag vX.Y.Z and publish the GitHub release. Only from a clean,
#                                 pushed master: running windows only ever update to releases tagged on master.
param([switch]$Publish)
$ErrorActionPreference = "Stop"
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:USERPROFILE\toolchains\winlibs\mingw64\bin;$env:PATH"
Set-Location "$PSScriptRoot\.."

$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$proto = (Select-String -Path src\proto.rs -Pattern 'pub const VERSION: u32 = (\d+);').Matches[0].Groups[1].Value
$tag = "v$version"
$instVersion = (Select-String -Path installer\Cargo.toml -Pattern '^version = "(.+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
if ($instVersion -ne $version) { throw "version mismatch: Cargo.toml $version, installer\Cargo.toml $instVersion" }

if ($Publish) {
  $branch = git rev-parse --abbrev-ref HEAD
  if ($branch -ne "master") { throw "publish from master only (on '$branch'): merge sit into master first" }
  if (git status --porcelain) { throw "working tree not clean" }
  git fetch origin master --tags
  if ((git rev-parse HEAD) -ne (git rev-parse origin/master)) { throw "master is not pushed / up to date with origin" }
  if (git tag -l $tag) { throw "$tag already exists: bump the version in Cargo.toml and installer\Cargo.toml" }
  # The Linux download of exactly this commit, from CI (before anything is tagged).
  $linux = "scuttle-linux-x86_64"
  $run = gh run list --workflow linux.yml --branch master --commit (git rev-parse HEAD) --status success --limit 1 --json databaseId --jq ".[0].databaseId"
  if (-not $run) { throw "no successful Linux workflow run for this commit on master: wait for it (gh run list --workflow linux.yml)" }
  if (Test-Path dist\linux) { Remove-Item dist\linux -Recurse -Force }
  gh run download $run -n $linux -D dist\linux; if ($LASTEXITCODE) { throw "could not download the Linux build" }
  $sum = ((Get-Content "dist\linux\$linux.tar.gz.sha256" -Raw) -split "\s+")[0]
  if ((Get-FileHash "dist\linux\$linux.tar.gz" -Algorithm SHA256).Hash -ne $sum) { throw "the Linux build does not match its SHA-256" }
}

cargo build --release -j 2; if ($LASTEXITCODE) { throw "app build failed" }
Push-Location installer; cargo build --release -j 2; $rc = $LASTEXITCODE; Pop-Location; if ($rc) { throw "installer build failed" }
New-Item -ItemType Directory dist -Force | Out-Null
Copy-Item installer\target\release\scuttle-setup.exe dist\Scuttle-Setup.exe -Force
$hash = (Get-FileHash dist\Scuttle-Setup.exe -Algorithm SHA256).Hash.ToLower()
"$hash  Scuttle-Setup.exe" | Set-Content dist\Scuttle-Setup.exe.sha256 -Encoding ascii
"{`"version`":`"$version`",`"proto`":$proto}" | Set-Content dist\update.json -Encoding ascii
"$tag (protocol $proto): {0}  ({1:n1} MB)" -f $hash, ((Get-Item dist\Scuttle-Setup.exe).Length / 1MB)

if ($Publish) {
  # The tag is public: never the personal email of the global git config.
  git -c user.name=Lebowzz -c user.email=100530737+Lebowzz@users.noreply.github.com tag -a $tag -m "Scuttle $version"
  if ($LASTEXITCODE) { throw "tagging failed" }
  git push origin $tag
  # Install steps go above the generated changelog.
  (Get-Content tools\release-notes.md -Raw).Replace("{tag}", $tag) | Set-Content dist\release-notes.md -Encoding ascii
  gh release create $tag dist\Scuttle-Setup.exe dist\Scuttle-Setup.exe.sha256 dist\update.json "dist\linux\$linux.tar.gz" "dist\linux\$linux.tar.gz.sha256" LICENSE THIRD-PARTY-NOTICES.md --target master --title "Scuttle $version" --notes-file dist\release-notes.md --generate-notes
}
