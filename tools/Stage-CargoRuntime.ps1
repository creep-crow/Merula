# Cargo may hard-link an exported DLL to release/deps. The scheduler
# deliberately rejects multiply linked modules, including local builds.
# Give the runtime its own file without changing the cached artifact.
param([Parameter(Mandatory=$true)][string]$Path)
$ErrorActionPreference='Stop'
$runtime=Get-Item -LiteralPath $Path -Force
if ($runtime.PSIsContainer -or $runtime.Extension -ne '.dll' -or
    ($runtime.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    throw "Expected a regular Cargo DLL at $Path"
}
$candidate=Join-Path $runtime.DirectoryName ([IO.Path]::GetRandomFileName())
[IO.File]::Copy($runtime.FullName,$candidate,$false)
try {
    # A true null suppresses the backup on both Windows PowerShell and pwsh.
    [IO.File]::Replace($candidate,$runtime.FullName,[System.Management.Automation.Language.NullString]::Value)
} catch {
    [IO.File]::Delete($candidate)
    throw
}
