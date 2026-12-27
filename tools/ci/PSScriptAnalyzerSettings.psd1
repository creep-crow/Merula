# Pinned PSScriptAnalyzer settings for Merula first-party PowerShell scripts.
# Enforces all Error and Warning severities with no broad rule exclusions;
# any future rule exclusion must be documented here with a brief rationale.
@{
    Severity     = @('Error', 'Warning')
    ExcludeRules = @()
}
