$ErrorActionPreference = 'Stop'

$repoRoot = (Resolve-Path "$PSScriptRoot/../..").Path
$prepareScript = Join-Path $repoRoot 'tools/ci/Prepare-Windows.ps1'

function Assert-FileContent([string]$Path, [string]$Expected, [string]$Message) {
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "$Message. Expected file to remain intact: $Path"
    }
    $actual = Get-Content -LiteralPath $Path -Raw
    if ($actual -ne $Expected) {
        throw "$Message. Unexpected file content at '$Path'. Expected '$Expected', got '$actual'."
    }
}

function Assert-NormalizedFileContent([string]$Path, [string]$Expected, [string]$Message) {
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "$Message. Expected file to remain intact: $Path"
    }
    $actual = (Get-Content -LiteralPath $Path -Raw) -replace "`r`n", "`n"
    if ($actual -ne $Expected) {
        throw "$Message. Unexpected file content at '$Path'. Expected '$Expected', got '$actual'."
    }
}

function Assert-PrepareRustThrows(
    [string]$WorkspaceRoot,
    [string]$RustupHome,
    [string]$CargoHome,
    [string[]]$ExpectedSubstrings,
    [string]$Message
) {
    $env:RUSTUP_HOME = $RustupHome
    $env:CARGO_HOME = $CargoHome
    $caught = $null
    Push-Location
    try {
        & $prepareScript -Stage Rust -Root $WorkspaceRoot | Out-Null
    } catch {
        $caught = $_.Exception.Message
    } finally {
        Pop-Location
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

function New-SentinelFile([string]$Path, [string]$Content) {
    $parent = Split-Path -Parent $Path
    if (-not [string]::IsNullOrWhiteSpace($parent)) {
        New-Item -ItemType Directory -Path $parent -Force | Out-Null
    }
    Set-Content -LiteralPath $Path -Value $Content -NoNewline
}

$savedRustupHome = $env:RUSTUP_HOME
$savedCargoHome = $env:CARGO_HOME
$savedPath = $env:PATH
$tempRoot = Join-Path ([IO.Path]::GetTempPath()) ('nsp-prepare-windows-' + [Guid]::NewGuid().ToString('N'))

try {
    New-Item -ItemType Directory -Path $tempRoot -Force | Out-Null

    $rootSentinel = Join-Path $tempRoot 'root-sentinel.txt'
    $workRoot = Join-Path $tempRoot 'work'
    $workSentinel = Join-Path $workRoot 'work-sentinel.txt'
    $roarDir = Join-Path $workRoot 'roar'
    $roarSentinel = Join-Path $roarDir 'src/lib.c'
    $managedRustupDir = Join-Path $workRoot 'rust/rustup'
    $managedRustupSentinel = Join-Path $managedRustupDir 'partial.txt'
    $managedCargoDir = Join-Path $workRoot 'rust/cargo'
    $managedCargoBinDir = Join-Path $managedCargoDir 'bin'
    $managedCargoBinSentinel = Join-Path $managedCargoBinDir 'partial.txt'
    $customRustupDir = Join-Path $tempRoot 'custom-rustup'
    $customRustupSentinel = Join-Path $customRustupDir 'sentinel.txt'
    $customCargoDir = Join-Path $tempRoot 'custom-cargo'
    $customCargoBinDir = Join-Path $customCargoDir 'bin'
    $customCargoBinSentinel = Join-Path $customCargoBinDir 'sentinel.txt'
    $customCargoStub = Join-Path $customCargoBinDir 'cargo.exe'

    New-SentinelFile $rootSentinel 'root-ok'
    New-SentinelFile $workSentinel 'work-ok'
    New-SentinelFile $roarSentinel '// roar-ok'
    New-SentinelFile $managedRustupSentinel 'managed-rustup-partial'
    New-SentinelFile $managedCargoBinSentinel 'managed-cargo-bin-partial'
    New-SentinelFile $customRustupSentinel 'custom-rustup-ok'
    New-SentinelFile $customCargoBinSentinel 'custom-cargo-bin-ok'
    # Non-executable stub ensures Test-ToolCommand exercises command failure without touching real toolchains.
    New-SentinelFile $customCargoStub 'not-a-valid-pe'

    function Assert-AllSentinelsIntact([string]$Context) {
        Assert-FileContent $rootSentinel 'root-ok' $Context
        Assert-FileContent $workSentinel 'work-ok' $Context
        Assert-FileContent $roarSentinel '// roar-ok' $Context
        Assert-FileContent $managedRustupSentinel 'managed-rustup-partial' $Context
        Assert-FileContent $managedCargoBinSentinel 'managed-cargo-bin-partial' $Context
        Assert-FileContent $customRustupSentinel 'custom-rustup-ok' $Context
        Assert-FileContent $customCargoBinSentinel 'custom-cargo-bin-ok' $Context
        Assert-FileContent $customCargoStub 'not-a-valid-pe' $Context
        $installer = Join-Path $tempRoot 'work/ci-toolchains/rustup-init.exe'
        if (Test-Path -LiteralPath $installer) {
            throw "$Context. Unexpected rustup-init.exe download artifact at: $installer"
        }
    }

    # 1. Workspace root itself (with and without trailing separator)
    Assert-PrepareRustThrows $tempRoot $tempRoot $managedCargoDir @('Refusing to clean unmanaged RUSTUP_HOME', 'work\rust\rustup') 'Workspace root RUSTUP_HOME must be rejected'
    Assert-AllSentinelsIntact 'After workspace root RUSTUP_HOME rejection'

    Assert-PrepareRustThrows $tempRoot ($tempRoot + '\') $managedCargoDir @('Refusing to clean unmanaged RUSTUP_HOME', 'work\rust\rustup') 'Workspace root with trailing separator must be rejected'
    Assert-AllSentinelsIntact 'After workspace root trailing-separator rejection'

    # 2. Workspace work\ directory itself (with and without trailing separator)
    Assert-PrepareRustThrows $tempRoot $workRoot $managedCargoDir @('Refusing to clean unmanaged RUSTUP_HOME', 'work\rust\rustup') 'work root RUSTUP_HOME must be rejected'
    Assert-AllSentinelsIntact 'After work root RUSTUP_HOME rejection'

    Assert-PrepareRustThrows $tempRoot ($workRoot + '\') $managedCargoDir @('Refusing to clean unmanaged RUSTUP_HOME', 'work\rust\rustup') 'work\ with trailing separator must be rejected'
    Assert-AllSentinelsIntact 'After work\ trailing-separator rejection'

    # 3. Sibling source directory under work/ (absolute and relative)
    Assert-PrepareRustThrows $tempRoot $roarDir $managedCargoDir @('Refusing to clean unmanaged RUSTUP_HOME', 'work\rust\rustup') 'Sibling source directory work\roar must be rejected'
    Assert-AllSentinelsIntact 'After absolute work\roar rejection'

    Assert-PrepareRustThrows $tempRoot 'work/roar' $managedCargoDir @('Refusing to clean unmanaged RUSTUP_HOME', 'work\rust\rustup') 'Relative sibling source directory work/roar must be rejected'
    Assert-AllSentinelsIntact 'After relative work/roar rejection'

    # 4. Atomic pre-validation: managed RUSTUP_HOME paired with unmanaged CARGO_HOME must not delete managed RUSTUP_HOME
    Assert-PrepareRustThrows $tempRoot $managedRustupDir $roarDir @('Refusing to clean unmanaged CARGO_HOME/bin', 'work\rust\cargo\bin') 'Unmanaged CARGO_HOME must abort before deleting managed RUSTUP_HOME'
    Assert-AllSentinelsIntact 'After managed RUSTUP_HOME + unmanaged CARGO_HOME rejection'

    # 5. Swapped managed directories must be rejected without deleting either directory
    Assert-PrepareRustThrows $tempRoot $managedCargoBinDir $managedRustupDir @('Refusing to clean unmanaged RUSTUP_HOME', 'work\rust\rustup') 'Swapped managed directories must be rejected'
    Assert-AllSentinelsIntact 'After swapped managed directories rejection'

    # 6. Custom external paths with failing cargo.exe stub must remain untouched
    Assert-PrepareRustThrows $tempRoot $customRustupDir $customCargoDir @('Refusing to clean unmanaged RUSTUP_HOME', 'work\rust\rustup') 'Custom external RUSTUP_HOME/CARGO_HOME must be rejected'
    Assert-AllSentinelsIntact 'After custom external paths rejection'

    # 7. Managed RUSTUP_HOME paired with custom external CARGO_HOME (with failing cargo.exe stub) must preserve both
    Assert-PrepareRustThrows $tempRoot $managedRustupDir $customCargoDir @('Refusing to clean unmanaged CARGO_HOME/bin', 'work\rust\cargo\bin') 'Custom external CARGO_HOME must abort before deleting managed RUSTUP_HOME'
    Assert-AllSentinelsIntact 'After managed RUSTUP_HOME + custom external CARGO_HOME rejection'

    # 8. Offline Sources helpers: Checkout-Pinned idempotency, remote set-url, dirty reset, partial recovery, and Reset-RoarProduct
    $tokens = $null
    $parseErrors = $null
    $prepareAst = [System.Management.Automation.Language.Parser]::ParseFile($prepareScript, [ref]$tokens, [ref]$parseErrors)
    if ($parseErrors -and $parseErrors.Count -gt 0) {
        throw "Prepare-Windows.ps1 failed to parse: $($parseErrors[0].Message)"
    }
    $helperNames = @(
        'Get-NormalizedPath',
        'Assert-WorkPath',
        'Move-Toolchain',
        'Invoke-GitProbe',
        'Find-GitLockFiles',
        'Test-FileLocked',
        'Test-ActiveGitProcess',
        'Get-GitLockState',
        'Assert-NoActiveGitLocks',
        'Sync-PinnedRepository',
        'Restore-FreshManagedCheckout',
        'Checkout-Pinned',
        'Reset-RoarProduct'
    )
    $helperDefs = @{}
    foreach ($fn in $prepareAst.FindAll({ param($node) $node -is [System.Management.Automation.Language.FunctionDefinitionAst] }, $true)) {
        if ($helperNames -contains $fn.Name) {
            $helperDefs[$fn.Name] = $fn.Extent.Text
        }
    }
    foreach ($name in $helperNames) {
        if (-not $helperDefs.ContainsKey($name)) {
            throw "Expected helper function '$name' in Prepare-Windows.ps1"
        }
    }

    function Invoke-GitChecked([string[]]$Arguments, [string]$Message) {
        $output = & git @Arguments
        if ($LASTEXITCODE) {
            throw "$Message (exit $LASTEXITCODE)"
        }
        return $output
    }

    $sourcesRoot = Join-Path $tempRoot 'sources-workspace'
    New-Item -ItemType Directory -Path (Join-Path $sourcesRoot 'work') -Force | Out-Null

    $upstreamPrimary = Join-Path $tempRoot 'upstream-primary'
    New-Item -ItemType Directory -Path $upstreamPrimary -Force | Out-Null
    $null = Invoke-GitChecked @('-C', $upstreamPrimary, 'init', '-q') 'Failed to initialize upstream primary repo'
    $null = Invoke-GitChecked @('-C', $upstreamPrimary, 'config', 'uploadpack.allowAnySHA1InWant', 'true') 'Failed to enable allowAnySHA1InWant on primary'
    Set-Content -LiteralPath (Join-Path $upstreamPrimary 'hello.txt') -Value "roar-v1`n" -NoNewline -Encoding Ascii
    Set-Content -LiteralPath (Join-Path $upstreamPrimary 'other.txt') -Value "other`n" -NoNewline -Encoding Ascii
    Set-Content -LiteralPath (Join-Path $upstreamPrimary '.gitignore') -Value "ignored.rs`n" -NoNewline -Encoding Ascii
    $null = Invoke-GitChecked @('-C', $upstreamPrimary, 'add', 'hello.txt', 'other.txt', '.gitignore') 'Failed to stage rev1'
    $null = Invoke-GitChecked @('-C', $upstreamPrimary, '-c', 'user.name=Test', '-c', 'user.email=test@example.invalid', 'commit', '-q', '-m', 'rev1') 'Failed to commit rev1'
    $rev1 = (Invoke-GitChecked @('-C', $upstreamPrimary, 'rev-parse', 'HEAD') 'Failed to resolve rev1').Trim()

    Set-Content -LiteralPath (Join-Path $upstreamPrimary 'hello.txt') -Value "roar-v2`n" -NoNewline -Encoding Ascii
    $null = Invoke-GitChecked @('-C', $upstreamPrimary, 'add', 'hello.txt') 'Failed to stage rev2'
    $null = Invoke-GitChecked @('-C', $upstreamPrimary, '-c', 'user.name=Test', '-c', 'user.email=test@example.invalid', 'commit', '-q', '-m', 'rev2') 'Failed to commit rev2'
    $rev2 = (Invoke-GitChecked @('-C', $upstreamPrimary, 'rev-parse', 'HEAD') 'Failed to resolve rev2').Trim()

    $upstreamMirror = Join-Path $tempRoot 'upstream-mirror'
    $null = Invoke-GitChecked @('clone', '-q', $upstreamPrimary, $upstreamMirror) 'Failed to clone upstream mirror'
    $null = Invoke-GitChecked @('-C', $upstreamMirror, 'config', 'uploadpack.allowAnySHA1InWant', 'true') 'Failed to enable allowAnySHA1InWant on mirror'

    function ConvertTo-FileUri([string]$Path) {
        $full = [IO.Path]::GetFullPath($Path).Replace('\', '/')
        if ($full.StartsWith('/')) {
            return "file://$full"
        }
        return "file:///$full"
    }

    $upstreamPrimaryUri = ConvertTo-FileUri $upstreamPrimary
    $upstreamMirrorUri = ConvertTo-FileUri $upstreamMirror

    $roarScript = Join-Path $repoRoot 'modules/croksor/RoarSource.ps1'
    $minHookScript = Join-Path $repoRoot 'tools/MinHookSource.ps1'
    . $roarScript
    . $minHookScript
    $spec = Get-RoarSourceSpec $sourcesRoot
    $layers = 'host','recovery','realtime','silence','reuse','lookup','opt5'
    if ($spec.Patches.Count -ne $layers.Count) { throw 'ROAR stack length mismatch' }
    $spec.Revision = $rev1
    New-Item -ItemType Directory -Path (Split-Path -Parent $spec.Patches[0]) -Force | Out-Null
    $before = 'roar-v1'
    for ($i = 0; $i -lt $layers.Count; $i++) {
        $after = 'roar-v1-' + $layers[$i]
        if ((Split-Path -Leaf $spec.Patches[$i]) -cne "roar-1.2.1-$($layers[$i]).patch") {
            throw "Unexpected ROAR layer at position $i"
        }
        $patchText = @(
            'diff --git a/hello.txt b/hello.txt',
            '--- a/hello.txt',
            '+++ b/hello.txt',
            '@@ -1 +1 @@',
            "-$before",
            "+$after",
            ''
        ) -join "`n"
        Set-Content -LiteralPath $spec.Patches[$i] -Value $patchText -NoNewline -Encoding Ascii
        $before = $after
    }

    function Assert-RoarFailure([scriptblock]$Action, [string]$Expected) {
        try { & $Action } catch {
            if ($_.Exception.Message -notlike "*$Expected*") { throw }
            return
        }
        throw "Expected ROAR failure containing '$Expected'"
    }

    & {
        $root = (Resolve-Path -LiteralPath $sourcesRoot).Path
        foreach ($name in $helperNames) {
            Invoke-Expression $helperDefs[$name]
        }
        Push-Location -LiteralPath $root
        try {
            $minhookDir = Join-Path $root 'work/minhook'
            $minhookFile = Join-Path $minhookDir 'hello.txt'

            # 8a. Fresh Checkout-Pinned
            Checkout-Pinned $upstreamPrimaryUri 'work/minhook' $rev1 | Out-Null
            if ((Invoke-GitChecked @('-C', $minhookDir, 'rev-parse', 'HEAD') 'Failed to read minhook HEAD').Trim() -ne $rev1) {
                throw 'Fresh Checkout-Pinned did not check out rev1'
            }
            Assert-NormalizedFileContent $minhookFile "roar-v1`n" 'Fresh Checkout-Pinned content mismatch'

            # 8b. Repeat Checkout-Pinned on clean matching checkout
            Checkout-Pinned $upstreamPrimaryUri 'work/minhook' $rev1 | Out-Null
            if ((Invoke-GitChecked @('-C', $minhookDir, 'rev-parse', 'HEAD') 'Failed to read minhook HEAD on repeat').Trim() -ne $rev1) {
                throw 'Repeat Checkout-Pinned changed HEAD unexpectedly'
            }
            Assert-NormalizedFileContent $minhookFile "roar-v1`n" 'Repeat Checkout-Pinned content mismatch'

            # 8c. Dirty working tree recovery
            Set-Content -LiteralPath $minhookFile -Value 'dirty-edit' -NoNewline -Encoding Ascii
            $untrackedFile = Join-Path $minhookDir 'untracked.txt'
            New-SentinelFile $untrackedFile 'stale'
            Checkout-Pinned $upstreamPrimaryUri 'work/minhook' $rev1 | Out-Null
            Assert-NormalizedFileContent $minhookFile "roar-v1`n" 'Dirty Checkout-Pinned did not restore tracked file'
            if (Test-Path -LiteralPath $untrackedFile) {
                throw 'Dirty Checkout-Pinned did not clean untracked file'
            }

            # 8d. Existing origin remote URL update via git remote set-url and revision update
            Checkout-Pinned $upstreamMirrorUri 'work/minhook' $rev2 | Out-Null
            if ((Invoke-GitChecked @('-C', $minhookDir, 'rev-parse', 'HEAD') 'Failed to read updated HEAD').Trim() -ne $rev2) {
                throw 'Checkout-Pinned did not update to rev2'
            }
            Assert-NormalizedFileContent $minhookFile "roar-v2`n" 'Updated Checkout-Pinned content mismatch'
            $actualOrigin = (Invoke-GitChecked @('-C', $minhookDir, 'remote', 'get-url', 'origin') 'Failed to read origin URL').Trim()
            if ($actualOrigin -ne $upstreamMirrorUri) {
                throw "Expected origin remote '$upstreamMirrorUri', got '$actualOrigin'"
            }

            # 8e. Recovery from partial non-git directory
            $roarCheckoutDir = $spec.Source
            $partialMarker = Join-Path $roarCheckoutDir 'partial.txt'
            New-SentinelFile $partialMarker 'partial-leftover'
            Checkout-Pinned $upstreamPrimaryUri $roarCheckoutDir $rev1 | Out-Null
            if (Test-Path -LiteralPath $partialMarker) {
                throw 'Checkout-Pinned did not remove partial non-git directory'
            }
            if ((Invoke-GitChecked @('-C', $roarCheckoutDir, 'rev-parse', 'HEAD') 'Failed to read recovered roar HEAD').Trim() -ne $rev1) {
                throw 'Recovered Checkout-Pinned did not check out rev1'
            }

            # 8f. Recovery from partial git directory (initialized with stale origin remote, no HEAD)
            Remove-Item -LiteralPath $roarCheckoutDir -Recurse -Force
            New-Item -ItemType Directory -Path $roarCheckoutDir -Force | Out-Null
            $null = Invoke-GitChecked @('-C', $roarCheckoutDir, 'init', '-q') 'Failed to init partial git dir'
            $null = Invoke-GitChecked @('-C', $roarCheckoutDir, 'remote', 'add', 'origin', 'https://invalid.invalid/stale.git') 'Failed to add stale remote'
            Checkout-Pinned $upstreamPrimaryUri $roarCheckoutDir $rev1 | Out-Null
            if ((Invoke-GitChecked @('-C', $roarCheckoutDir, 'rev-parse', 'HEAD') 'Failed to read partial-git recovered HEAD').Trim() -ne $rev1) {
                throw 'Partial-git Checkout-Pinned did not check out rev1'
            }
            $recoveredOrigin = (Invoke-GitChecked @('-C', $roarCheckoutDir, 'remote', 'get-url', 'origin') 'Failed to read recovered origin URL').Trim()
            if ($recoveredOrigin -ne $upstreamPrimaryUri) {
                throw "Expected recovered origin '$upstreamPrimaryUri', got '$recoveredOrigin'"
            }

            # 8g. Recovery from truncated .git/index
            $minhookIndex = Join-Path $minhookDir '.git/index'
            if (-not (Test-Path -LiteralPath $minhookIndex -PathType Leaf)) {
                throw "Expected .git/index to exist before truncation test: $minhookIndex"
            }
            [IO.File]::WriteAllBytes($minhookIndex, [byte[]]@(0x44, 0x49, 0x52, 0x43))
            Checkout-Pinned $upstreamPrimaryUri 'work/minhook' $rev1 | Out-Null
            if ((Invoke-GitChecked @('-C', $minhookDir, 'rev-parse', '--verify', 'HEAD^{commit}') 'Failed to read HEAD after truncated index recovery').Trim() -ne $rev1) {
                throw 'Truncated index recovery did not check out rev1'
            }
            Assert-NormalizedFileContent $minhookFile "roar-v1`n" 'Truncated index recovery content mismatch'
            $postTruncStatus = (Invoke-GitChecked @('-C', $minhookDir, 'status', '--porcelain') 'Failed to run status after truncated index recovery') -join "`n"
            if (-not [string]::IsNullOrWhiteSpace($postTruncStatus)) {
                throw "Expected clean status after truncated index recovery, got: $postTruncStatus"
            }

            # 8h. Recovery from corrupt loose HEAD object
            $headObjPath = Join-Path $minhookDir (Join-Path '.git/objects' (Join-Path $rev1.Substring(0, 2) $rev1.Substring(2)))
            if (-not (Test-Path -LiteralPath $headObjPath -PathType Leaf)) {
                throw "Expected loose HEAD object to exist before corruption test: $headObjPath"
            }
            $headObjItem = Get-Item -LiteralPath $headObjPath
            $headObjItem.Attributes = $headObjItem.Attributes -band (-bnot [IO.FileAttributes]::ReadOnly)
            [IO.File]::WriteAllText($headObjPath, 'corrupt-loose-head-object')
            Checkout-Pinned $upstreamPrimaryUri 'work/minhook' $rev2 | Out-Null
            if ((Invoke-GitChecked @('-C', $minhookDir, 'rev-parse', '--verify', 'HEAD^{commit}') 'Failed to read HEAD after corrupt loose object recovery').Trim() -ne $rev2) {
                throw 'Corrupt loose HEAD object recovery did not check out rev2'
            }
            Assert-NormalizedFileContent $minhookFile "roar-v2`n" 'Corrupt loose HEAD object recovery content mismatch'
            $postCorruptStatus = (Invoke-GitChecked @('-C', $minhookDir, 'status', '--porcelain') 'Failed to run status after corrupt loose object recovery') -join "`n"
            if (-not [string]::IsNullOrWhiteSpace($postCorruptStatus)) {
                throw "Expected clean status after corrupt loose HEAD object recovery, got: $postCorruptStatus"
            }

            # 8i. Active (recent) .git/index.lock must be reported clearly without deleting lock or checkout
            $indexLockPath = Join-Path $minhookDir '.git/index.lock'
            New-SentinelFile $indexLockPath 'active-lock-sentinel'
            foreach ($targetRev in @($rev1, $rev2)) {
                $activeLockErr = $null
                try {
                    Checkout-Pinned $upstreamPrimaryUri 'work/minhook' $targetRev | Out-Null
                } catch {
                    $activeLockErr = $_.Exception.Message
                }
                if (($null -eq $activeLockErr) -or ($activeLockErr -notlike '*Active Git lock detected*') -or ($activeLockErr -notlike '*index.lock*')) {
                    throw "Expected clear active-lock error for target '$targetRev', got: $activeLockErr"
                }
                Assert-FileContent $indexLockPath 'active-lock-sentinel' 'Active lock file must not be deleted'
                if ((Invoke-GitChecked @('-C', $minhookDir, 'rev-parse', '--verify', 'HEAD^{commit}') 'Failed to read HEAD after active lock rejection').Trim() -ne $rev2) {
                    throw 'Checkout must remain unmodified when an active lock is detected'
                }
            }

            # 8j. Backdated .git/index.lock that is still held open must be treated as active
            $lockItem = Get-Item -LiteralPath $indexLockPath
            $lockItem.LastWriteTimeUtc = [DateTime]::UtcNow.AddMinutes(-30)
            $heldStream = [IO.File]::Open($indexLockPath, [IO.FileMode]::Open, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
            try {
                $heldLockErr = $null
                try {
                    Checkout-Pinned $upstreamPrimaryUri 'work/minhook' $rev1 | Out-Null
                } catch {
                    $heldLockErr = $_.Exception.Message
                }
                if (($null -eq $heldLockErr) -or ($heldLockErr -notlike '*Active Git lock detected*') -or ($heldLockErr -notlike '*held open*')) {
                    throw "Expected held-open active-lock error, got: $heldLockErr"
                }
                if (-not (Test-Path -LiteralPath $indexLockPath -PathType Leaf)) {
                    throw 'Held-open lock file must not be deleted'
                }
            } finally {
                $heldStream.Dispose()
            }

            # 8k. Backdated, unlocked .git/index.lock with an active Git process must still be treated as active
            & {
                $expectedCheckoutPath = Get-NormalizedPath 'work/minhook'
                $checkedPaths = New-Object 'System.Collections.Generic.List[string]'
                function Test-ActiveGitProcess([string]$CheckoutPath) {
                    $checkedPaths.Add((Get-NormalizedPath $CheckoutPath))
                    return $true
                }
                $activeProcErr = $null
                try {
                    Checkout-Pinned $upstreamPrimaryUri 'work/minhook' $rev1 | Out-Null
                } catch {
                    $activeProcErr = $_.Exception.Message
                }
                if (($null -eq $activeProcErr) -or ($activeProcErr -notlike '*Active Git lock detected*') -or ($activeProcErr -notlike '*active Git process*')) {
                    throw "Expected active-Git-process lock error, got: $activeProcErr"
                }
                if (($checkedPaths.Count -lt 1) -or ($checkedPaths[0] -ne $expectedCheckoutPath)) {
                    throw "Expected Test-ActiveGitProcess to be checked for '$expectedCheckoutPath', got: $($checkedPaths -join ', ')"
                }
                Assert-FileContent $indexLockPath 'active-lock-sentinel' 'Active-process lock file must not be deleted'
                if ((Invoke-GitChecked @('-C', $minhookDir, 'rev-parse', '--verify', 'HEAD^{commit}') 'Failed to read HEAD after active-process lock rejection').Trim() -ne $rev2) {
                    throw 'Checkout must remain unmodified when an active Git process is detected'
                }
            }

            # 8l. Demonstrably abandoned .git/index.lock (old, not held open, no active Git process) recovers cleanly on revision change.
            # Stub Test-ActiveGitProcess in a child scope so unrelated host Git processes cannot make this fixture flaky while keeping the production check conservative.
            & {
                $expectedCheckoutPath = Get-NormalizedPath 'work/minhook'
                $checkedPaths = New-Object 'System.Collections.Generic.List[string]'
                function Test-ActiveGitProcess([string]$CheckoutPath) {
                    $checkedPaths.Add((Get-NormalizedPath $CheckoutPath))
                    return $false
                }
                Checkout-Pinned $upstreamPrimaryUri 'work/minhook' $rev1 | Out-Null
                if (($checkedPaths.Count -lt 1) -or ($checkedPaths -notcontains $expectedCheckoutPath)) {
                    throw "Expected abandoned-lock recovery to consult Test-ActiveGitProcess for '$expectedCheckoutPath', got: $($checkedPaths -join ', ')"
                }
            }
            if (Test-Path -LiteralPath $indexLockPath) {
                throw 'Demonstrably abandoned lock recovery did not clear stale index.lock'
            }
            if ((Invoke-GitChecked @('-C', $minhookDir, 'rev-parse', '--verify', 'HEAD^{commit}') 'Failed to read HEAD after abandoned lock recovery').Trim() -ne $rev1) {
                throw 'Demonstrably abandoned lock recovery did not check out rev1'
            }
            Assert-NormalizedFileContent $minhookFile "roar-v1`n" 'Demonstrably abandoned lock recovery content mismatch'
            $leftoverStaging = @(Get-ChildItem -LiteralPath (Join-Path $root 'work') -Filter '.*.staging-*' -Force -ErrorAction SilentlyContinue)
            if ($leftoverStaging.Count -gt 0) {
                throw "Unexpected leftover staging directories under work/: $($leftoverStaging.FullName -join ', ')"
            }

            # 8m. Assert-WorkPath boundary enforcement in Checkout-Pinned
            foreach ($badPath in @('../escape-checkout', 'work')) {
                $escapedErr = $null
                try {
                    Checkout-Pinned $upstreamPrimaryUri $badPath $rev1 | Out-Null
                } catch {
                    $escapedErr = $_.Exception.Message
                }
                if (($null -eq $escapedErr) -or ($escapedErr -notlike '*escapes workspace work directory*')) {
                    throw "Checkout-Pinned must reject path '$badPath', got: $escapedErr"
                }
            }

            # 9. Real seven-layer Git operations with no network or host cargo.
            $roarProductFile = Join-Path $spec.Product 'hello.txt'
            $patched = "roar-v1-opt5`n"
            $savedIndex = $env:GIT_INDEX_FILE
            try {
                $env:GIT_INDEX_FILE = Join-Path $tempRoot 'sentinel-index'
                Reset-RoarProduct $spec
                Assert-NormalizedFileContent $roarProductFile $patched 'Initial ROAR patch content mismatch'
                Sync-RoarProductTree $spec $spec.Product
                if (($env:GIT_INDEX_FILE -ne (Join-Path $tempRoot 'sentinel-index')) -or (Test-Path -LiteralPath $env:GIT_INDEX_FILE)) {
                    throw 'ROAR verification changed the calling Git index'
                }
            } finally {
                $env:GIT_INDEX_FILE = $savedIndex
            }
            $null = Invoke-GitChecked @('-C',$spec.Product,'diff','--cached','--exit-code') 'ROAR verifier modified the checkout index'

            # Keep Cargo's cached dependency fresh without rewriting its inputs.
            $expectedMtime = [DateTime]::SpecifyKind([DateTime]::new(2026, 1, 2, 3, 4, 5), [DateTimeKind]::Utc)
            (Get-Item -LiteralPath $roarProductFile).LastWriteTimeUtc = $expectedMtime
            Reset-RoarProduct $spec
            Assert-NormalizedFileContent $roarProductFile $patched 'Clean repeat ROAR patch content mismatch'
            if ((Get-Item -LiteralPath $roarProductFile).LastWriteTimeUtc -ne $expectedMtime) {
                throw 'Clean repeat ROAR checkout did not preserve LastWriteTimeUtc'
            }
            # Staged changes alone must invalidate the checkout even if the
            # working files still match the expected seven-layer tree.
            $null = Invoke-GitChecked @('-C',$spec.Product,'add','hello.txt') 'Failed to stage a product change'
            Assert-RoarFailure { Sync-RoarProductTree $spec $spec.Product } 'unexpected staged changes'
            Reset-RoarProduct $spec
            $null = Invoke-GitChecked @('-C',$spec.Product,'diff','--cached','--exit-code') 'Staged change survived a ROAR refresh'
            Assert-NormalizedFileContent $roarProductFile $patched 'Staged change recovery content mismatch'
            $extra = Join-Path $spec.Product 'extra.txt'
            New-SentinelFile $extra 'untracked-only'
            Reset-RoarProduct $spec
            if (Test-Path -LiteralPath $extra) { throw 'Untracked file alone did not invalidate the ROAR checkout' }

            # A change to even the last patch must not reuse the old product.
            $alt = $spec.PSObject.Copy()
            $alt.Patches = $spec.Patches.Clone()
            $alt.Patches[6] = Join-Path $tempRoot 'roar-test-alt.patch'
            $altText = [IO.File]::ReadAllText($spec.Patches[6]).Replace('+roar-v1-opt5','+roar-v1-alt')
            [IO.File]::WriteAllText($alt.Patches[6], $altText)
            Reset-RoarProduct $alt
            Assert-NormalizedFileContent $roarProductFile "roar-v1-alt`n" 'Changed ROAR patch did not rebuild the product'
            Reset-RoarProduct $spec
            Assert-NormalizedFileContent $roarProductFile $patched 'Restoring original ROAR patch failed'

            # Reverse application alone would accept unrelated edits and ignored files.
            $unrelated = Join-Path $spec.Product 'other.txt'
            Set-Content -LiteralPath $unrelated -Value 'edited' -NoNewline -Encoding Ascii
            Assert-RoarFailure { Sync-RoarProductTree $spec $spec.Product } 'unexpected changes'
            Assert-FileContent $unrelated 'edited' 'Standalone build modified unrelated content'
            $null = Invoke-GitChecked @('-C',$spec.Product,'restore','other.txt') 'Failed to restore unrelated content'
            $stale = Join-Path $spec.Product 'ignored.rs'
            New-SentinelFile $stale 'unexpected'
            Assert-RoarFailure { Sync-RoarProductTree $spec $spec.Product } 'unexpected changes'
            Assert-FileContent $stale 'unexpected' 'Standalone build removed an extra source'
            Set-Content -LiteralPath $roarProductFile -Value "roar-v1-silence`n" -NoNewline -Encoding Ascii
            Reset-RoarProduct $spec
            Assert-NormalizedFileContent $roarProductFile $patched 'Repeat ROAR patch content mismatch'
            if (Test-Path -LiteralPath $stale) { throw 'Stale ROAR product source survived CI refresh' }
            Set-Content -LiteralPath $roarProductFile -Value "roar-v1-silence`n" -NoNewline -Encoding Ascii
            Assert-RoarFailure { Sync-RoarProductTree $spec $spec.Product } 'incomplete patch stack'
            Assert-NormalizedFileContent $roarProductFile "roar-v1-silence`n" 'Partial ROAR stack was modified'
            $null = Invoke-GitChecked @('-C',$spec.Product,'restore','hello.txt') 'Failed to restore pristine pin'
            Sync-RoarProductTree $spec $spec.Product
            Assert-NormalizedFileContent $roarProductFile $patched 'Standalone build did not patch a pristine pin'

            $bad = $spec.PSObject.Copy()
            $bad.Revision = $rev2
            Assert-RoarFailure { Sync-RoarProductTree $bad $spec.Product } 'validated pin'
            $bad = $spec.PSObject.Copy()
            $bad.Patches = $spec.Patches.Clone()
            $bad.Patches[6] = Join-Path $tempRoot 'missing.patch'
            Assert-RoarFailure { Reset-RoarProduct $bad } 'missing.patch'
            $bad.Patches[6] = $spec.Patches[0]
            Assert-RoarFailure { Reset-RoarProduct $bad } 'apply'
            Assert-NormalizedFileContent $roarProductFile $patched 'Invalid stack removed the previous ROAR checkout'
            if (Get-ChildItem -LiteralPath (Join-Path $root 'work') -Filter '.*.staging-*' -Force) {
                throw 'ROAR staging checkout left behind after failed patch'
            }
            $bad = $spec.PSObject.Copy()
            $bad.Product = '../escape-roar'
            Assert-RoarFailure { Reset-RoarProduct $bad } 'escapes workspace work directory'
            $bad.Product = $minhookDir
            Assert-RoarFailure { Reset-RoarProduct $bad } 'unmanaged ROAR checkout'
            if ([IO.Path]::DirectorySeparatorChar -eq '\') {
                # Keep both ends in this disposable workspace. Do not let a
                # recursive Windows PowerShell cleanup traverse the junction.
                $link = Join-Path $spec.Product 'nested-link'
                New-Item -ItemType Junction -Path $link -Target $minhookDir | Out-Null
                try {
                    Assert-RoarFailure { Reset-RoarProduct $spec } 'linked ROAR checkout'
                    Assert-RoarFailure { Sync-RoarProductTree $spec $spec.Product } 'linked ROAR checkout'
                    Assert-NormalizedFileContent $minhookFile "roar-v1`n" 'ROAR verifier touched the junction target'
                } finally {
                    [IO.Directory]::Delete($link, $false)
                }
            }
            $productLock = Join-Path $spec.Product '.git/index.lock'
            New-SentinelFile $productLock 'active-product-lock'
            Assert-RoarFailure { Reset-RoarProduct $spec } 'Active Git lock detected'
            Assert-FileContent $productLock 'active-product-lock' 'ROAR refresh deleted a live Git lock'
        } finally {
            Pop-Location
        }
    }

    # 10. Standalone -Stage Sources with CARGO_HOME/RUSTUP_HOME unset and with custom overrides
    $standaloneRoot = Join-Path $tempRoot 'standalone-sources'
    # Exercise the actual bootstrap in a disposable copy with both remotes
    # redirected to the offline fixture. This also checks helper discovery.
    $standalonePrepare = Join-Path $standaloneRoot 'tools/ci/Prepare-Windows.ps1'
    $standaloneMinHook = Join-Path $standaloneRoot 'tools/MinHookSource.ps1'
    $standaloneRoar = Join-Path $standaloneRoot 'modules/croksor/RoarSource.ps1'
    New-Item -ItemType Directory -Path (Split-Path -Parent $standalonePrepare) -Force | Out-Null
    New-Item -ItemType Directory -Path (Split-Path -Parent $standaloneMinHook) -Force | Out-Null
    New-Item -ItemType Directory -Path (Split-Path -Parent $standaloneRoar) -Force | Out-Null
    Copy-Item -LiteralPath (Split-Path -Parent $spec.Patches[0]) -Destination (Split-Path -Parent $standaloneRoar) -Recurse
    $bootstrap = [IO.File]::ReadAllText($prepareScript)
    $bootstrap = $bootstrap.Replace('https://github.com/AOMediaCodec/roar.git', $upstreamPrimaryUri)
    if ($bootstrap -match "Checkout-Pinned 'https?://") { throw 'Unexpected remote in standalone fixture' }
    [IO.File]::WriteAllText($standalonePrepare, $bootstrap)
    $minHookSpec = Get-MinHookSourceSpec $standaloneRoot
    $minHookHelper = [IO.File]::ReadAllText($minHookScript).Replace($minHookSpec.Url, $upstreamPrimaryUri).Replace($minHookSpec.Revision, $rev1)
    if ($minHookHelper -match 'https?://') { throw 'Unexpected MinHook remote in standalone fixture' }
    [IO.File]::WriteAllText($standaloneMinHook, $minHookHelper)
    $helper = [IO.File]::ReadAllText($roarScript).Replace((Get-RoarSourceSpec $standaloneRoot).Revision, $rev1)
    [IO.File]::WriteAllText($standaloneRoar, $helper)
    $prepareScript = $standalonePrepare
    $savedProtocols = $env:GIT_ALLOW_PROTOCOL
    $env:GIT_ALLOW_PROTOCOL = 'file'
    try {
        # 10a. CARGO_HOME and RUSTUP_HOME unset
        $env:CARGO_HOME = $null
        $env:RUSTUP_HOME = $null
        $standaloneErr = $null
        Push-Location
        try {
            & $prepareScript -Stage Sources -Root $standaloneRoot | Out-Null
        } catch {
            $standaloneErr = $_.Exception.Message
        } finally {
            Pop-Location
        }
        $expectedManagedCargo = [IO.Path]::GetFullPath((Join-Path $standaloneRoot 'work/rust/cargo'))
        $expectedManagedRustup = [IO.Path]::GetFullPath((Join-Path $standaloneRoot 'work/rust/rustup'))
        $expectedManagedCargoExe = [IO.Path]::GetFullPath((Join-Path $expectedManagedCargo 'bin/cargo.exe'))
        if ($env:CARGO_HOME -ne $expectedManagedCargo) {
            throw "Standalone -Stage Sources must initialize CARGO_HOME to '$expectedManagedCargo', got '$($env:CARGO_HOME)'"
        }
        if ($env:RUSTUP_HOME -ne $expectedManagedRustup) {
            throw "Standalone -Stage Sources must initialize RUSTUP_HOME to '$expectedManagedRustup', got '$($env:RUSTUP_HOME)'"
        }
        if (($null -eq $standaloneErr) -or ($standaloneErr -notlike "*$expectedManagedCargoExe*")) {
            throw "Standalone -Stage Sources did not resolve cargo.exe from managed CARGO_HOME ('$expectedManagedCargoExe'). Got: $standaloneErr"
        }

        # 10b. Custom CARGO_HOME and RUSTUP_HOME overrides preserved without cleanup
        $customSourcesCargo = Join-Path $tempRoot 'custom-sources-cargo'
        $customSourcesRustup = Join-Path $tempRoot 'custom-sources-rustup'
        $customSourcesCargoSentinel = Join-Path $customSourcesCargo 'keep.txt'
        $customSourcesRustupSentinel = Join-Path $customSourcesRustup 'keep.txt'
        New-SentinelFile $customSourcesCargoSentinel 'cargo-override-ok'
        New-SentinelFile $customSourcesRustupSentinel 'rustup-override-ok'
        $env:CARGO_HOME = $customSourcesCargo
        $env:RUSTUP_HOME = $customSourcesRustup
        $overrideErr = $null
        Push-Location
        try {
            & $prepareScript -Stage Sources -Root $standaloneRoot | Out-Null
        } catch {
            $overrideErr = $_.Exception.Message
        } finally {
            Pop-Location
        }
        $expectedCustomCargoExe = [IO.Path]::GetFullPath((Join-Path $customSourcesCargo 'bin/cargo.exe'))
        if ($env:CARGO_HOME -ne [IO.Path]::GetFullPath($customSourcesCargo)) {
            throw "Standalone -Stage Sources must preserve custom CARGO_HOME '$customSourcesCargo', got '$($env:CARGO_HOME)'"
        }
        if ($env:RUSTUP_HOME -ne [IO.Path]::GetFullPath($customSourcesRustup)) {
            throw "Standalone -Stage Sources must preserve custom RUSTUP_HOME '$customSourcesRustup', got '$($env:RUSTUP_HOME)'"
        }
        if (($null -eq $overrideErr) -or ($overrideErr -notlike "*$expectedCustomCargoExe*")) {
            throw "Standalone -Stage Sources did not resolve cargo.exe from custom CARGO_HOME ('$expectedCustomCargoExe'). Got: $overrideErr"
        }
        Assert-FileContent $customSourcesCargoSentinel 'cargo-override-ok' 'Custom CARGO_HOME override must remain intact'
        Assert-FileContent $customSourcesRustupSentinel 'rustup-override-ok' 'Custom RUSTUP_HOME override must remain intact'
    } finally {
        $env:GIT_ALLOW_PROTOCOL = $savedProtocols
    }

    Write-Output 'Prepare-Windows.ps1 cleanup boundary and Sources idempotency regression tests passed.'
} finally {
    $env:RUSTUP_HOME = $savedRustupHome
    $env:CARGO_HOME = $savedCargoHome
    $env:PATH = $savedPath
    if (Test-Path -LiteralPath $tempRoot) {
        Remove-Item -LiteralPath $tempRoot -Recurse -Force
    }
}
