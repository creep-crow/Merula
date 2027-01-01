$ErrorActionPreference = 'Stop'

$helper = Join-Path $PSScriptRoot 'Build-CaptureFixtures.ps1'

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

$savedLog = $env:NSP_FAKE_CLANG_LOG
$savedFail = $env:NSP_FAKE_CLANG_FAIL_ON
$tempRoot = Join-Path ([IO.Path]::GetTempPath()) ('nsp-build-fixtures-' + [Guid]::NewGuid().ToString('N'))

try {
    $fakeRoot = Join-Path $tempRoot 'repo'
    $probeDir = Join-Path $fakeRoot 'tools/endpoint-probe'
    New-Item -ItemType Directory -Path $probeDir -Force | Out-Null
    $fixtureSource = Join-Path $probeDir 'Capture-Fixture.c'
    Set-Content -LiteralPath $fixtureSource -Value '/* fixture stub */' -NoNewline

    $fakeClang = Join-Path $tempRoot 'fake-clang.ps1'
    @'
$line = ($args -join '|')
Add-Content -LiteralPath $env:NSP_FAKE_CLANG_LOG -Value $line
$outPath = $null
for ($i = 0; $i -lt $args.Count; $i++) {
    if ($args[$i] -eq '-o' -and ($i + 1) -lt $args.Count) {
        $outPath = $args[$i + 1]
    }
}
if (-not [string]::IsNullOrWhiteSpace($env:NSP_FAKE_CLANG_FAIL_ON) -and $outPath -like "*$($env:NSP_FAKE_CLANG_FAIL_ON)*") {
    exit 1
}
if ($outPath) {
    Set-Content -LiteralPath $outPath -Value $line -NoNewline
}
exit 0
'@ | Set-Content -LiteralPath $fakeClang -NoNewline

    $warningFlags = @('-Wall', '-Wextra', '-Werror')

    # 1. Build-NativeCapture.ps1 variants: capture-fixture + capture-fixture-delay
    $logCapture = Join-Path $tempRoot 'clang-capture.log'
    $env:NSP_FAKE_CLANG_LOG = $logCapture
    $env:NSP_FAKE_CLANG_FAIL_ON = $null

    & $helper -Root $fakeRoot -Clang $fakeClang -WarningFlags $warningFlags -Variants @('capture-fixture', 'capture-fixture-delay') -FailureMessage 'Capture test fixture build failed'

    $linesCapture = @(Get-Content -LiteralPath $logCapture)
    if ($linesCapture.Count -ne 2) {
        throw "Expected 2 clang invocations for Build-NativeCapture variants, got $($linesCapture.Count)"
    }
    $resolvedFakeRoot = (Resolve-Path -LiteralPath $fakeRoot).Path
    $resolvedSource = Join-Path $resolvedFakeRoot 'tools/endpoint-probe/Capture-Fixture.c'
    $outBase = Join-Path $resolvedFakeRoot 'build/capture-fixture/nsp_fixture.dll'
    $outDelay = Join-Path $resolvedFakeRoot 'build/capture-fixture-delay/nsp_fixture.dll'
    $outAbi = Join-Path $resolvedFakeRoot 'build/capture-fixture-abi/nsp_fixture.dll'

    if (-not (Test-Path -LiteralPath $outBase -PathType Leaf)) { throw "Missing $outBase" }
    if (-not (Test-Path -LiteralPath $outDelay -PathType Leaf)) { throw "Missing $outDelay" }
    if (Test-Path -LiteralPath $outAbi) { throw "Unexpected ABI fixture built for NativeCapture variants: $outAbi" }

    $expectedBase = (@('-O2', '-shared') + $warningFlags + @($resolvedSource, '-o', $outBase)) -join '|'
    $expectedDelay = (@('-O2', '-shared') + $warningFlags + @('-DNSP_TEST_BOUNDARY_DELAY', $resolvedSource, '-o', $outDelay)) -join '|'
    if ($linesCapture[0] -ne $expectedBase) {
        throw "Unexpected flags for capture-fixture. Expected '$expectedBase', got '$($linesCapture[0])'"
    }
    if ($linesCapture[1] -ne $expectedDelay) {
        throw "Unexpected flags for capture-fixture-delay. Expected '$expectedDelay', got '$($linesCapture[1])'"
    }

    # 2. Build-NativeHook.ps1 variants: capture-fixture + capture-fixture-delay + capture-fixture-abi
    $logHook = Join-Path $tempRoot 'clang-hook.log'
    $env:NSP_FAKE_CLANG_LOG = $logHook
    & $helper -Root $fakeRoot -Clang $fakeClang -WarningFlags $warningFlags -Variants @('capture-fixture', 'capture-fixture-delay', 'capture-fixture-abi') -FailureMessage 'Native hook fixture build failed'

    $linesHook = @(Get-Content -LiteralPath $logHook)
    if ($linesHook.Count -ne 3) {
        throw "Expected 3 clang invocations for Build-NativeHook variants, got $($linesHook.Count)"
    }
    if (-not (Test-Path -LiteralPath $outAbi -PathType Leaf)) { throw "Missing $outAbi" }
    $expectedAbi = (@('-O2', '-shared') + $warningFlags + @('-DNSP_TEST_HOOK_ABI', $resolvedSource, '-o', $outAbi)) -join '|'
    if ($linesHook[2] -ne $expectedAbi) {
        throw "Unexpected flags for capture-fixture-abi. Expected '$expectedAbi', got '$($linesHook[2])'"
    }

    # 3. Compiler failure surfaces exact caller-provided -FailureMessage
    $env:NSP_FAKE_CLANG_FAIL_ON = 'capture-fixture-delay'
    Assert-Throws {
        & $helper -Root $fakeRoot -Clang $fakeClang -WarningFlags $warningFlags -Variants @('capture-fixture', 'capture-fixture-delay') -FailureMessage 'Capture test fixture build failed'
    } @('Capture test fixture build failed') 'Compiler failure should throw NativeCapture failure message'

    $env:NSP_FAKE_CLANG_FAIL_ON = 'capture-fixture-abi'
    Assert-Throws {
        & $helper -Root $fakeRoot -Clang $fakeClang -WarningFlags $warningFlags -Variants @('capture-fixture-abi') -FailureMessage 'Native hook fixture build failed'
    } @('Native hook fixture build failed') 'Compiler failure should throw NativeHook failure message'
    $env:NSP_FAKE_CLANG_FAIL_ON = $null

    # 4. Missing clang executable throws clear error
    Assert-Throws {
        & $helper -Root $fakeRoot -Clang (Join-Path $tempRoot 'no-such-clang.exe') -WarningFlags $warningFlags -Variants @('capture-fixture')
    } @('Clang compiler executable not found') 'Missing -Clang should throw'

    # 5. Missing Capture-Fixture.c source throws clear error
    $emptyRoot = Join-Path $tempRoot 'empty-repo'
    New-Item -ItemType Directory -Path $emptyRoot -Force | Out-Null
    Assert-Throws {
        & $helper -Root $emptyRoot -Clang $fakeClang -WarningFlags $warningFlags -Variants @('capture-fixture')
    } @('Capture fixture source not found') 'Missing Capture-Fixture.c should throw'

    # 6. Invalid variant name is rejected by ValidateSet
    Assert-Throws {
        & $helper -Root $fakeRoot -Clang $fakeClang -WarningFlags $warningFlags -Variants @('capture-fixture-unknown')
    } @('capture-fixture-unknown') 'Invalid variant name should be rejected'

    Write-Output 'Build-CaptureFixtures.ps1 regression tests passed.'
} finally {
    $env:NSP_FAKE_CLANG_LOG = $savedLog
    $env:NSP_FAKE_CLANG_FAIL_ON = $savedFail
    if (Test-Path -LiteralPath $tempRoot) {
        Remove-Item -LiteralPath $tempRoot -Recurse -Force
    }
}
