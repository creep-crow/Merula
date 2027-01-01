param(
    [string]$Root = '',
    [Parameter(Mandatory = $true)][string]$Clang,
    [string[]]$WarningFlags = @(),
    [Parameter(Mandatory = $true)][ValidateSet('capture-fixture', 'capture-fixture-delay', 'capture-fixture-abi')][string[]]$Variants,
    [string]$FailureMessage = 'Capture test fixture build failed'
)
$ErrorActionPreference = 'Stop'

$resolvedRoot = if ([string]::IsNullOrWhiteSpace($Root)) {
    (Resolve-Path "$PSScriptRoot/../..").Path
} else {
    (Resolve-Path -LiteralPath $Root).Path
}

if ([string]::IsNullOrWhiteSpace($Clang) -or -not (Test-Path -LiteralPath $Clang -PathType Leaf)) {
    throw "Clang compiler executable not found: $Clang"
}
if ([string]::IsNullOrWhiteSpace($FailureMessage)) {
    $FailureMessage = 'Capture test fixture build failed'
}

$source = Join-Path $resolvedRoot 'tools/endpoint-probe/Capture-Fixture.c'
if (-not (Test-Path -LiteralPath $source -PathType Leaf)) {
    throw "Capture fixture source not found: $source"
}

foreach ($kind in $Variants) {
    $fixture = Join-Path $resolvedRoot ('build/' + $kind)
    New-Item -ItemType Directory -Force -Path $fixture | Out-Null
    $flags = @('-O2', '-shared') + $WarningFlags
    if ($kind -eq 'capture-fixture-delay') {
        $flags += '-DNSP_TEST_BOUNDARY_DELAY'
    } elseif ($kind -eq 'capture-fixture-abi') {
        $flags += '-DNSP_TEST_HOOK_ABI'
    }
    $global:LASTEXITCODE = 0
    & $Clang @flags $source -o (Join-Path $fixture 'nsp_fixture.dll')
    if ($LASTEXITCODE) {
        throw $FailureMessage
    }
}
