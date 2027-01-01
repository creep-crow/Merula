$ErrorActionPreference = 'Stop'

$repoRoot = (Resolve-Path "$PSScriptRoot/..").Path
. (Join-Path $repoRoot 'tools/MinHookSource.ps1')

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

function Invoke-GitChecked([string[]]$Arguments, [string]$Message) {
    $output = & git @Arguments
    if ($LASTEXITCODE) {
        throw "$Message (git exit $LASTEXITCODE)"
    }
    return $output
}

$savedFakeLog = $env:FAKE_CLANG_LOG
$savedFakeFailOn = $env:FAKE_CLANG_FAIL_ON
$tempRoot = Join-Path ([IO.Path]::GetTempPath()) ('nsp-minhook-source-' + [Guid]::NewGuid().ToString('N'))

try {
    New-Item -ItemType Directory -Path $tempRoot -Force | Out-Null

    # 1. Get-MinHookSourceSpec returns pinned URL, commit SHA, default directory, and C source list
    $defaultSpec = Get-MinHookSourceSpec
    if ($defaultSpec.Url -ne 'https://github.com/TsudaKageyu/minhook.git') {
        throw "Unexpected MinHook URL: $($defaultSpec.Url)"
    }
    if ($defaultSpec.Revision -cnotmatch '^[0-9a-f]{40}$') {
        throw "Expected 40-character lowercase hex MinHook revision, got: $($defaultSpec.Revision)"
    }
    if ($defaultSpec.RelativeDirectory -ne 'work/minhook') {
        throw "Unexpected MinHook relative directory: $($defaultSpec.RelativeDirectory)"
    }
    if ($defaultSpec.Directory -ne 'work/minhook') {
        throw "Unexpected MinHook default directory without Root: $($defaultSpec.Directory)"
    }
    $expectedSources = @('hook.c', 'buffer.c', 'trampoline.c', 'hde/hde64.c')
    if (($defaultSpec.Sources -join ',') -ne ($expectedSources -join ',')) {
        throw "Unexpected MinHook sources: $($defaultSpec.Sources -join ', ')"
    }

    $rootedSpec = Get-MinHookSourceSpec $tempRoot
    $expectedRootedDir = Join-Path (Join-Path $tempRoot 'work') 'minhook'
    if ($rootedSpec.Directory -ne $expectedRootedDir) {
        throw "Unexpected MinHook rooted directory. Expected '$expectedRootedDir', got '$($rootedSpec.Directory)'."
    }

    # 2. Set up a disposable local Git repository mimicking a MinHook checkout
    $fakeMh = $expectedRootedDir
    New-Item -ItemType Directory -Path (Join-Path $fakeMh 'include') -Force | Out-Null
    New-Item -ItemType Directory -Path (Join-Path $fakeMh 'src/hde') -Force | Out-Null
    Set-Content -LiteralPath (Join-Path $fakeMh 'include/MinHook.h') -Value "/* stub */`n" -NoNewline -Encoding Ascii
    foreach ($src in $expectedSources) {
        Set-Content -LiteralPath (Join-Path $fakeMh "src/$src") -Value "int mh_stub(void) { return 0; }`n" -NoNewline -Encoding Ascii
    }
    $null = Invoke-GitChecked @('-C', $fakeMh, 'init', '-q') 'Failed to init fake MinHook repo'
    $null = Invoke-GitChecked @('-C', $fakeMh, 'add', '.') 'Failed to stage fake MinHook files'
    $null = Invoke-GitChecked @('-C', $fakeMh, '-c', 'user.name=Test', '-c', 'user.email=test@example.invalid', 'commit', '-q', '-m', 'rev1') 'Failed to commit rev1'
    $rev1 = (Invoke-GitChecked @('-C', $fakeMh, 'rev-parse', 'HEAD') 'Failed to read rev1').Trim()

    Set-Content -LiteralPath (Join-Path $fakeMh 'include/MinHook.h') -Value "/* stub v2 */`n" -NoNewline -Encoding Ascii
    $null = Invoke-GitChecked @('-C', $fakeMh, 'add', 'include/MinHook.h') 'Failed to stage rev2'
    $null = Invoke-GitChecked @('-C', $fakeMh, '-c', 'user.name=Test', '-c', 'user.email=test@example.invalid', 'commit', '-q', '-m', 'rev2') 'Failed to commit rev2'
    $rev2 = (Invoke-GitChecked @('-C', $fakeMh, 'rev-parse', 'HEAD') 'Failed to read rev2').Trim()
    $null = Invoke-GitChecked @('-C', $fakeMh, 'checkout', '-q', '--detach', $rev1) 'Failed to detach at rev1'

    # 3. Resolve-MinHookDirectory resolves default, relative, and rooted paths
    Assert-PathEqual (Resolve-MinHookDirectory -Root $tempRoot) $fakeMh 'Default Resolve-MinHookDirectory should resolve work/minhook under Root'
    Assert-PathEqual (Resolve-MinHookDirectory -Root $tempRoot -MinHookDirectory 'work/minhook') $fakeMh 'Relative Resolve-MinHookDirectory should resolve under Root'
    Assert-PathEqual (Resolve-MinHookDirectory -Root $tempRoot -MinHookDirectory $fakeMh) $fakeMh 'Rooted Resolve-MinHookDirectory should resolve directly'

    # 4. Create a fake clang wrapper that logs invocations and writes stub .o files
    $logFile = Join-Path $tempRoot 'clang-invocations.log'
    if ([IO.Path]::DirectorySeparatorChar -eq '\') {
        $fakeClang = Join-Path $tempRoot 'fake-clang.cmd'
        $cmdBody = @(
            '@echo off',
            'setlocal enabledelayedexpansion',
            '>>"%FAKE_CLANG_LOG%" echo %*',
            'set "OUT="',
            'set "SRC="',
            ':loop',
            'if "%~1"=="" goto done',
            'if "%~1"=="-o" (',
            '  set "OUT=%~2"',
            '  shift',
            ') else if "%~1"=="-c" (',
            '  set "SRC=%~2"',
            '  shift',
            ')',
            'shift',
            'goto loop',
            ':done',
            'if not "%FAKE_CLANG_FAIL_ON%"=="" (',
            '  echo !SRC! | findstr /i /c:"%FAKE_CLANG_FAIL_ON%" >nul',
            '  if not errorlevel 1 exit /b 1',
            ')',
            'if not "%OUT%"=="" (',
            '  >"%OUT%" echo fake-obj',
            ')',
            'exit /b 0'
        ) -join "`r`n"
        Set-Content -LiteralPath $fakeClang -Value ($cmdBody + "`r`n") -NoNewline -Encoding Ascii
    } else {
        $fakeClang = Join-Path $tempRoot 'fake-clang.sh'
        $shBody = @(
            '#!/bin/sh',
            'printf "%s\n" "$*" >> "$FAKE_CLANG_LOG"',
            'OUT=""',
            'SRC=""',
            'while [ "$#" -gt 0 ]; do',
            '  case "$1" in',
            '    -o) OUT="$2"; shift 2 ;;',
            '    -c) SRC="$2"; shift 2 ;;',
            '    *) shift ;;',
            '  esac',
            'done',
            'if [ -n "$FAKE_CLANG_FAIL_ON" ]; then',
            '  case "$SRC" in',
            '    *"$FAKE_CLANG_FAIL_ON"*) exit 1 ;;',
            '  esac',
            'fi',
            'if [ -n "$OUT" ]; then',
            '  printf "fake-obj\n" > "$OUT"',
            'fi',
            'exit 0'
        ) -join "`n"
        Set-Content -LiteralPath $fakeClang -Value ($shBody + "`n") -NoNewline -Encoding Ascii
        & chmod +x $fakeClang
        if ($LASTEXITCODE) { throw 'Failed to mark fake-clang.sh executable' }
    }

    $env:FAKE_CLANG_LOG = $logFile
    $env:FAKE_CLANG_FAIL_ON = $null

    # 5. Build-MinHookObjects rejects revision mismatch (default pinned SHA and explicit wrong SHA)
    $outMismatch = Join-Path $tempRoot 'out-mismatch'
    Assert-Throws {
        Build-MinHookObjects -MinHookDirectory $fakeMh -OutputDirectory $outMismatch -Clang $fakeClang
    } @('MinHook revision mismatch') 'Build-MinHookObjects must reject checkout that does not match pinned SHA'

    Assert-Throws {
        Build-MinHookObjects -MinHookDirectory $fakeMh -OutputDirectory $outMismatch -Clang $fakeClang -ExpectedRevision $rev2
    } @('MinHook revision mismatch') 'Build-MinHookObjects must reject checkout that does not match explicit expected SHA'

    if (Test-Path -LiteralPath (Join-Path $outMismatch 'minhook-obj')) {
        throw 'Build-MinHookObjects must not create minhook-obj when revision verification fails'
    }

    # 6. Build-MinHookObjects compiles all four objects into <out>/minhook-obj without -Werror
    $outOk = Join-Path $tempRoot 'out-ok'
    $objs = @(Build-MinHookObjects -MinHookDirectory $fakeMh -OutputDirectory $outOk -Clang $fakeClang -ExpectedRevision $rev1)
    $expectedObjNames = @('hook.o', 'buffer.o', 'trampoline.o', 'hde64.o')
    if ($objs.Count -ne $expectedObjNames.Count) {
        throw "Expected $($expectedObjNames.Count) compiled MinHook objects, got $($objs.Count)"
    }
    $expectedObjDir = Join-Path $outOk 'minhook-obj'
    for ($i = 0; $i -lt $expectedObjNames.Count; $i++) {
        $expectedObjPath = Join-Path $expectedObjDir $expectedObjNames[$i]
        if (-not (Test-Path -LiteralPath $expectedObjPath -PathType Leaf)) {
            throw "Expected compiled object file to exist: $expectedObjPath"
        }
        Assert-PathEqual $objs[$i] $expectedObjPath "Unexpected object path at index $i"
    }

    $logLines = @(Get-Content -LiteralPath $logFile)
    if ($logLines.Count -ne $expectedSources.Count) {
        throw "Expected $($expectedSources.Count) clang invocations, got $($logLines.Count)"
    }
    for ($i = 0; $i -lt $expectedSources.Count; $i++) {
        $line = $logLines[$i]
        if ($line -notlike '*-O2*') {
            throw "Expected -O2 flag in clang invocation $i, got: $line"
        }
        if ($line -notlike '*-I *include*') {
            throw "Expected -I <dir>/include in clang invocation $i, got: $line"
        }
        if ($line -notlike "*$($expectedSources[$i])*") {
            throw "Expected source '$($expectedSources[$i])' in clang invocation $i, got: $line"
        }
        if ($line -like '*-Werror*') {
            throw "Third-party MinHook compilation must not pass -Werror, got: $line"
        }
    }

    # 7. Build-MinHookObjects reports the failing source when clang returns non-zero
    $outFail = Join-Path $tempRoot 'out-fail'
    $env:FAKE_CLANG_FAIL_ON = 'trampoline.c'
    Assert-Throws {
        Build-MinHookObjects -MinHookDirectory $fakeMh -OutputDirectory $outFail -Clang $fakeClang -ExpectedRevision $rev1
    } @('MinHook object build failed: trampoline.c') 'Build-MinHookObjects must report failing source name'

    Write-Output 'MinHookSource.ps1 regression tests passed.'
} finally {
    $env:FAKE_CLANG_LOG = $savedFakeLog
    $env:FAKE_CLANG_FAIL_ON = $savedFakeFailOn
    if (Test-Path -LiteralPath $tempRoot) {
        Remove-Item -LiteralPath $tempRoot -Recurse -Force
    }
}
