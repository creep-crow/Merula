# Shared PowerShell assertion and temporary-directory helpers for regression tests.

function Assert-PathEqual([string]$Actual, [string]$Expected, [string]$Message) {
    $normActual = (Resolve-Path -LiteralPath $Actual).Path
    $normExpected = (Resolve-Path -LiteralPath $Expected).Path
    if ($normActual -ne $normExpected) {
        throw "$Message. Expected '$normExpected', got '$normActual'."
    }
}

function Assert-Throws([scriptblock]$Action, [string[]]$ExpectedSubstrings, [string]$Message) {
    $caught = $null
    try {
        & $Action | Out-Null
    } catch {
        $caught = $_.Exception.Message
    }
    if ($null -eq $caught) {
        throw "$Message. Expected an exception, but none was thrown."
    }
    foreach ($needle in $ExpectedSubstrings) {
        if ($caught -notlike "*$needle*") {
            throw "$Message. Expected error to contain '$needle', got: $caught"
        }
    }
}

function New-TestTempRoot([string]$Prefix) {
    $normalizedPrefix = $Prefix.TrimEnd('-')
    return Join-Path ([IO.Path]::GetTempPath()) ("$normalizedPrefix-" + [Guid]::NewGuid().ToString('N'))
}

function Remove-TestTempRoot([string]$Path) {
    if (-not [string]::IsNullOrWhiteSpace($Path) -and (Test-Path -LiteralPath $Path)) {
        Remove-Item -LiteralPath $Path -Recurse -Force
    }
}
