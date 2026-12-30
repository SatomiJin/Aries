# Publish a new version: .\tools\release.ps1 patch   (or minor, major)
# Raises the version, commits everything that is staged or changed, tags and pushes.
# GitHub then builds it, and every Aries updates itself.
param([ValidateSet('patch', 'minor', 'major')][string]$Part = 'patch', [string]$Message = '')
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot)
function Invoke-Git { git @args; if ($LASTEXITCODE) { throw "git $($args[0]) failed" } }

if ((git branch --show-current) -ne 'main') { throw 'Switch to the main branch first.' }
Invoke-Git fetch --quiet origin main
if (git log --oneline HEAD..origin/main) { throw 'GitHub has newer commits. Run: git pull' }

$utf8 = New-Object Text.UTF8Encoding $false
$toml = [IO.File]::ReadAllText("$PWD\Cargo.toml")
$old = [regex]::Match($toml, '(?m)^version = "(\d+)\.(\d+)\.(\d+)"')
$a, $b, $c = 1..3 | ForEach-Object { [int]$old.Groups[$_].Value }
$new = switch ($Part) { 'major' { "$($a + 1).0.0" } 'minor' { "$a.$($b + 1).0" } default { "$a.$b.$($c + 1)" } }

git status --short
if ((Read-Host "Publish Aries $new with the changes above? (y/n)") -ne 'y') { return }

$toml = $toml.Remove($old.Index, $old.Length).Insert($old.Index, "version = `"$new`"")
[IO.File]::WriteAllText("$PWD\Cargo.toml", $toml, $utf8)
$lock = [IO.File]::ReadAllText("$PWD\Cargo.lock")
$lock = [regex]::Replace($lock, '(name = "aries"\r?\nversion = ")[^"]+', "`${1}$new")
[IO.File]::WriteAllText("$PWD\Cargo.lock", $lock, $utf8)

Invoke-Git add -A
Invoke-Git commit -m $(if ($Message) { "Aries ${new}: $Message" } else { "Aries $new" })
Invoke-Git tag "v$new"
Invoke-Git push --atomic origin main "v$new"
Write-Host "Pushed. Progress: https://github.com/SatomiJin/Aries/actions"
