<#
.SYNOPSIS
Run focused, silent Phase 2 checks. This command never certifies a device.
.EXAMPLE
./tools/ci/Test-Phase2.ps1 -Stage P2.1,P2.2
.EXAMPLE
./tools/ci/Test-Phase2.ps1 -Stage P2.5 -Timing
.EXAMPLE
./tools/ci/Test-Phase2.ps1 -Stage P2.5,P2.8 -Timing -Cpu 2
.EXAMPLE
./tools/ci/Test-Phase2.ps1 -PlanOnly
.NOTES
Exit 0 means the selected checks passed, 1 means a check failed, 2 means
missing prerequisites or incomplete evidence. See summary.json for the
separate phase decision. Build the product before measuring P2.8.
#>
param(
    [string]$Python = 'python',
    [ValidateSet('All','P2.1','P2.2','P2.3','P2.4','P2.5','P2.6','P2.7','P2.8')]
    [string[]]$Stage = @('All'),
    [string]$OutputDirectory,
    [switch]$Timing,
    [ValidateRange(0,63)][int]$Cpu,
    [switch]$PlanOnly
)
$ErrorActionPreference = 'Stop'
$arguments = @("$PSScriptRoot/phase2_evidence.py", '--stage') + $Stage
if ($OutputDirectory) { $arguments += @('--output', $OutputDirectory) }
if ($Timing) { $arguments += '--timing' }
if ($PSBoundParameters.ContainsKey('Cpu')) { $arguments += @('--cpu', "$Cpu") }
if ($PlanOnly) { $arguments += '--plan' }
& $Python @arguments
exit $LASTEXITCODE
