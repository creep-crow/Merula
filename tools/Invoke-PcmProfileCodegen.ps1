param(
    [string]$Root = '',
    [string]$Python = '',
    [string]$Table = 'modules/native-capture/profiles/capture-profiles.json',
    [string]$OutFile = 'modules/pcm-capture/profile.generated.h'
)
$ErrorActionPreference = 'Stop'

$resolvedRoot = if ([string]::IsNullOrWhiteSpace($Root)) {
    (Resolve-Path "$PSScriptRoot/..").Path
} else {
    (Resolve-Path -LiteralPath $Root).Path
}

if ([string]::IsNullOrWhiteSpace($Table)) {
    throw 'Capture profile table path must be specified via -Table.'
}
if ([string]::IsNullOrWhiteSpace($OutFile)) {
    throw 'Generated header output path must be specified via -OutFile.'
}

$resolvedTable = if ([IO.Path]::IsPathRooted($Table)) { $Table } else { Join-Path $resolvedRoot $Table }
$resolvedOut = if ([IO.Path]::IsPathRooted($OutFile)) { $OutFile } else { Join-Path $resolvedRoot $OutFile }
$generator = Join-Path $resolvedRoot 'tools/capture-profile/gen_pcm_header.py'
if (-not (Test-Path -LiteralPath $generator -PathType Leaf)) {
    throw "PCM profile generator script not found: $generator"
}

$resolvedPython = $Python
if ([string]::IsNullOrWhiteSpace($resolvedPython)) {
    $command = Get-Command python -ErrorAction SilentlyContinue
    if ($command) {
        $resolvedPython = $command.Source
    }
}
if ([string]::IsNullOrWhiteSpace($resolvedPython) -or -not (Test-Path -LiteralPath $resolvedPython -PathType Leaf)) {
    throw 'Python is required to generate profile.generated.h; pass -Python'
}

$global:LASTEXITCODE = 0
& $resolvedPython $generator --table $resolvedTable --out $resolvedOut
if ($LASTEXITCODE) {
    throw 'PCM profile generation failed'
}
