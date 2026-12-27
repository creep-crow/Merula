# Strict check-only PowerShell syntax and PSScriptAnalyzer validation for first-party scripts.
param(
    [string]$SettingsPath = (Join-Path $PSScriptRoot 'PSScriptAnalyzerSettings.psd1'),
    [string]$RequiredAnalyzerVersion = '1.25.0',
    [switch]$SyntaxOnly
)
$ErrorActionPreference = 'Stop'

$root = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$excludedPrefixes = @(
    'modules/inferno-windows/',
    'modules/media-foundation/decoder/vendor/',
    'modules/audio-backends/third_party/',
    'modules/freesurround/vendor/'
)

$psFiles = & git -C $root ls-files '*.ps1'
if ($LASTEXITCODE) {
    throw 'Failed to list tracked PowerShell scripts with git ls-files'
}

$firstPartyFiles = @()
foreach ($relPath in $psFiles) {
    if (-not $relPath) { continue }
    $normalized = $relPath.Replace('\', '/')
    $skip = $false
    foreach ($prefix in $excludedPrefixes) {
        if ($normalized.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase)) {
            $skip = $true
            break
        }
    }
    if (-not $skip) {
        $firstPartyFiles += $normalized
    }
}

if ($firstPartyFiles.Count -eq 0) {
    throw 'No first-party PowerShell scripts found to lint'
}

$syntaxFailures = @()
foreach ($relPath in $firstPartyFiles) {
    $fullPath = Join-Path $root $relPath
    $tokens = $null
    $parseErrors = $null
    [void][System.Management.Automation.Language.Parser]::ParseFile($fullPath, [ref]$tokens, [ref]$parseErrors)
    if ($parseErrors -and $parseErrors.Count -gt 0) {
        foreach ($err in $parseErrors) {
            $syntaxFailures += "${relPath}:$($err.Extent.StartLineNumber): $($err.Message)"
        }
    }
}

$analyzerFindings = @()
if (-not $SyntaxOnly) {
    if (-not (Test-Path -LiteralPath $SettingsPath -PathType Leaf)) {
        throw "PSScriptAnalyzer settings file not found: $SettingsPath"
    }

    $availableModules = @(Get-Module -ListAvailable -Name 'PSScriptAnalyzer')
    if (-not [string]::IsNullOrWhiteSpace($RequiredAnalyzerVersion)) {
        $expectedVersion = [Version]$RequiredAnalyzerVersion
        $matchingModule = $availableModules | Where-Object { $_.Version -eq $expectedVersion } | Select-Object -First 1
        if (-not $matchingModule) {
            throw "Pinned PSScriptAnalyzer $RequiredAnalyzerVersion is not installed. Install it with: Save-Module -Name PSScriptAnalyzer -RequiredVersion $RequiredAnalyzerVersion -Repository PSGallery -Path (Join-Path `$HOME '.local/share/powershell/Modules') -Force"
        }
        Import-Module -Name 'PSScriptAnalyzer' -RequiredVersion $expectedVersion -ErrorAction Stop
    } else {
        if ($availableModules.Count -eq 0) {
            throw 'PSScriptAnalyzer module is not installed.'
        }
        Import-Module -Name 'PSScriptAnalyzer' -ErrorAction Stop
    }

    foreach ($relPath in $firstPartyFiles) {
        $fullPath = Join-Path $root $relPath
        $results = @(Invoke-ScriptAnalyzer -Path $fullPath -Settings $SettingsPath)
        foreach ($finding in $results) {
            $analyzerFindings += "$($finding.Severity) | $($finding.RuleName) | ${relPath}:$($finding.Line):$($finding.Column) | $($finding.Message)"
        }
    }
}

if ($syntaxFailures.Count -gt 0 -or $analyzerFindings.Count -gt 0) {
    foreach ($failure in $syntaxFailures) {
        Write-Error "SyntaxError | $failure" -ErrorAction Continue
    }
    foreach ($finding in $analyzerFindings) {
        Write-Error $finding -ErrorAction Continue
    }
    throw "PowerShell lint failed ($($syntaxFailures.Count) syntax error(s), $($analyzerFindings.Count) PSScriptAnalyzer finding(s))"
}

$mode = if ($SyntaxOnly) { 'syntax only' } else { "syntax + PSScriptAnalyzer $RequiredAnalyzerVersion" }
Write-Output "PowerShell lint passed ($($firstPartyFiles.Count) first-party script(s), $mode)."
