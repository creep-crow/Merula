# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
# Cold bootstrap for a GitHub-hosted Windows runner. No machine audio changes.
param(
    [ValidateSet('All','LLVM','Zig','Rust','Sources')][string]$Stage='All',
    [string]$Root=''
)
$ErrorActionPreference='Stop'
$ProgressPreference='SilentlyContinue'
$root=if([string]::IsNullOrWhiteSpace($Root)){(Resolve-Path "$PSScriptRoot/../..").Path}else{(Resolve-Path -LiteralPath $Root).Path}
Set-Location -LiteralPath $root
$tools=Join-Path $root 'work/ci-toolchains'
New-Item -ItemType Directory -Force $tools | Out-Null
function Get-NormalizedPath([string]$Path) {
    if([string]::IsNullOrWhiteSpace($Path)){throw 'Toolchain path cannot be empty'}
    $combined=if([IO.Path]::IsPathRooted($Path)){$Path}else{Join-Path $root $Path}
    $full=[IO.Path]::GetFullPath($combined)
    $pathRoot=[IO.Path]::GetPathRoot($full)
    if($full.Length -gt $pathRoot.Length) {
        $full=$full.TrimEnd([IO.Path]::DirectorySeparatorChar,[IO.Path]::AltDirectorySeparatorChar)
    }
    return $full
}
$managedLlvmLayout=Get-NormalizedPath (Join-Path $root 'work/rust-bootstrap/llvm-fast/llvm-mingw-20261006-ucrt-x86_64')
$managedLlvmStaging=Get-NormalizedPath (Join-Path $tools 'llvm-mingw-20261006-ucrt-x86_64')
$managedZigLayout=Get-NormalizedPath (Join-Path $root 'work/zig-bootstrap/zig-windows-x86_64-0.13.0')
$managedZigStaging=Get-NormalizedPath (Join-Path $tools 'zig-windows-x86_64-0.13.0')
$managedCargoHome=Get-NormalizedPath (Join-Path $root 'work/rust/cargo')
$managedCargoBin=Get-NormalizedPath (Join-Path $managedCargoHome 'bin')
$managedRustupHome=Get-NormalizedPath (Join-Path $root 'work/rust/rustup')
function Assert-WorkPath([string]$Path,[string]$Action) {
    $allowed=(Get-NormalizedPath (Join-Path $root 'work'))+[IO.Path]::DirectorySeparatorChar
    $normalized=Get-NormalizedPath $Path
    if(-not $normalized.StartsWith($allowed,[StringComparison]::OrdinalIgnoreCase)){throw "Toolchain $Action escapes workspace work directory: $Path"}
}
function Assert-ManagedCleanupTargets([object[]]$TargetPairs) {
    $validated=@()
    foreach($pair in $TargetPairs) {
        $actual=Get-NormalizedPath $pair.Actual
        $expected=Get-NormalizedPath $pair.Expected
        if(-not [string]::Equals($actual,$expected,[StringComparison]::OrdinalIgnoreCase)) {
            throw "Refusing to clean unmanaged $($pair.Name) directory '$actual'. Automatic cleanup is restricted to exact managed cache directory '$expected'."
        }
        $validated+=$actual
    }
    return $validated
}
function Remove-ManagedDirectories([object[]]$TargetPairs) {
    $validated=@(Assert-ManagedCleanupTargets $TargetPairs)
    foreach($dir in $validated) {
        if(Test-Path -LiteralPath $dir) {
            Remove-Item -LiteralPath $dir -Recurse -Force
        }
    }
}
function Move-Toolchain([string]$Source,[string]$Destination) {
    foreach($candidate in @($Source,$Destination)) {
        Assert-WorkPath $candidate 'move'
    }
    if(Test-Path -LiteralPath $Destination){throw 'Toolchain destination already exists'}
    Move-Item -LiteralPath $Source -Destination $Destination
}
function Test-ToolCommand([string]$Executable,[string[]]$Arguments) {
    if(-not (Test-Path -LiteralPath $Executable -PathType Leaf)){return $false}
    $previousErrorAction=$ErrorActionPreference
    $ErrorActionPreference='Continue'
    try {
        $global:LASTEXITCODE=0
        & $Executable @Arguments 2>&1 | Out-Host
        $ok=($LASTEXITCODE -eq 0)
        $global:LASTEXITCODE=0
        return $ok
    } catch {
        $global:LASTEXITCODE=0
        return $false
    } finally {
        $ErrorActionPreference=$previousErrorAction
    }
}
function Download-Verified([string]$Url,[string]$File,[string]$Sha256) {
    Write-Output "Downloading: $Url"
    & curl.exe --fail --location --silent --show-error --retry 2 --connect-timeout 30 --max-time 300 --output $File $Url
    if ($LASTEXITCODE) { throw "Download failed: $Url" }
    if ((Get-FileHash -Algorithm SHA256 -LiteralPath $File).Hash -ine $Sha256) {
        throw "Download hash mismatch: $Url"
    }
    Write-Output "Verified SHA256: $File"
}
if($Stage -in @('All','LLVM')) {
$layout=$managedLlvmLayout
$llvm=Join-Path $layout 'bin'
$clang=Join-Path $llvm 'clang.exe'
if(Test-ToolCommand $clang @('--version')) {
    Write-Output "Using cached LLVM-MinGW: $layout"
} else {
    if(Test-Path -LiteralPath $layout) {
        Write-Output "Cached LLVM-MinGW failed verification; removing partial directory: $layout"
    }
    Remove-ManagedDirectories @(
        @{ Name='LLVM layout'; Actual=$layout; Expected=$managedLlvmLayout },
        @{ Name='LLVM staging'; Actual=$managedLlvmStaging; Expected=$managedLlvmStaging }
    )
    Download-Verified 'https://github.com/mstorsjo/llvm-mingw/releases/download/20261006/llvm-mingw-20261006-ucrt-x86_64.zip' "$tools/llvm.zip" '317492c456aa27ee607a5919f1d2d38dcdc1112516a24d0bf4b00d078f52d17a'
    Write-Output 'Extracting LLVM-MinGW with Windows tar'
    & tar.exe -xf "$tools/llvm.zip" -C $tools
    if ($LASTEXITCODE) { throw 'LLVM extraction failed' }
    $extractedLlvm=Join-Path $tools 'llvm-mingw-20261006-ucrt-x86_64/bin'
    New-Item -ItemType Directory -Force (Split-Path $layout)|Out-Null
    Move-Toolchain (Split-Path $extractedLlvm) $layout
    & $clang --version
    if ($LASTEXITCODE) { throw 'LLVM clang is unavailable' }
}
$env:NSP_LLVM_BIN=$llvm
$env:PATH="$llvm;$env:PATH"
if($env:GITHUB_ENV) {
    "NSP_LLVM_BIN=$llvm" | Out-File -FilePath $env:GITHUB_ENV -Encoding utf8 -Append
}
if($env:GITHUB_PATH) {
    $llvm | Out-File -FilePath $env:GITHUB_PATH -Encoding utf8 -Append
}
}
if($Stage -in @('All','Zig')) {
$layout=$managedZigLayout
$zig=Join-Path $layout 'zig.exe'
if(Test-ToolCommand $zig @('version')) {
    Write-Output "Using cached Zig: $layout"
} else {
    if(Test-Path -LiteralPath $layout) {
        Write-Output "Cached Zig failed verification; removing partial directory: $layout"
    }
    Remove-ManagedDirectories @(
        @{ Name='Zig layout'; Actual=$layout; Expected=$managedZigLayout },
        @{ Name='Zig staging'; Actual=$managedZigStaging; Expected=$managedZigStaging }
    )
    Download-Verified 'https://ziglang.org/download/0.13.0/zig-windows-x86_64-0.13.0.zip' "$tools/zig.zip" 'd859994725ef9402381e557c60bb57497215682e355204d754ee3df75ee3c158'
    Write-Output 'Extracting Zig with Windows tar'
    & tar.exe -xf "$tools/zig.zip" -C $tools
    if ($LASTEXITCODE) { throw 'Zig extraction failed' }
    $extractedZig=Join-Path $tools 'zig-windows-x86_64-0.13.0/zig.exe'
    New-Item -ItemType Directory -Force (Split-Path $layout)|Out-Null
    Move-Toolchain (Split-Path $extractedZig) $layout
    & $zig version
    if ($LASTEXITCODE) { throw 'Zig is unavailable' }
}
$env:NSP_ZIG=$zig
if($env:GITHUB_ENV) {
    "NSP_ZIG=$zig" | Out-File -FilePath $env:GITHUB_ENV -Encoding utf8 -Append
}
}

$cargoHome=Get-NormalizedPath $(if(-not [string]::IsNullOrWhiteSpace($env:CARGO_HOME)){$env:CARGO_HOME}else{$managedCargoHome})
$rustupHome=Get-NormalizedPath $(if(-not [string]::IsNullOrWhiteSpace($env:RUSTUP_HOME)){$env:RUSTUP_HOME}else{$managedRustupHome})
$env:CARGO_HOME=$cargoHome
$env:RUSTUP_HOME=$rustupHome

if($Stage -in @('All','Rust')) {
$cargoBin=Get-NormalizedPath (Join-Path $cargoHome 'bin')
$rustup=Join-Path $cargoBin 'rustup.exe'
$cargo=Join-Path $cargoBin 'cargo.exe'
$rustToolchain='1.97.1-x86_64-pc-windows-gnullvm'
$rustCached=(Test-ToolCommand $cargo @('--version')) -and (Test-ToolCommand $cargo @("+$rustToolchain",'fmt','--version')) -and (Test-ToolCommand $cargo @("+$rustToolchain",'clippy','--version'))
if($rustCached) {
    Write-Output "Using cached Rust toolchain: $rustupHome"
} else {
    $rustCleanupTargets=@(
        @{ Name='RUSTUP_HOME'; Actual=$rustupHome; Expected=$managedRustupHome },
        @{ Name='CARGO_HOME/bin'; Actual=$cargoBin; Expected=$managedCargoBin }
    )
    $null=Assert-ManagedCleanupTargets $rustCleanupTargets
    if((Test-Path -LiteralPath $rustupHome) -or (Test-Path -LiteralPath $cargoBin)) {
        Write-Output "Cached Rust toolchain failed verification; removing partial directories: $rustupHome, $cargoBin"
        Remove-ManagedDirectories $rustCleanupTargets
    }
    Download-Verified 'https://static.rust-lang.org/rustup/archive/1.28.2/x86_64-pc-windows-gnu/rustup-init.exe' "$tools/rustup-init.exe" 'ccbfd951d8024856043b3a0c3903a59f39937bce8d3074768b0d3da55f21e817'
    $env:RUSTUP_INIT_SKIP_PATH_CHECK='yes'
    & "$tools/rustup-init.exe" -y --no-modify-path --profile minimal --default-host x86_64-pc-windows-gnullvm --default-toolchain 1.97.1
    if ($LASTEXITCODE) { throw 'Pinned Rust installation failed' }
    & $rustup component add --toolchain $rustToolchain rustfmt clippy
    if ($LASTEXITCODE) { throw 'Pinned Rust lint component installation failed' }
    & $cargo --version
    if ($LASTEXITCODE) { throw 'Cargo is unavailable' }
    & $cargo "+$rustToolchain" fmt --version
    if ($LASTEXITCODE) { throw 'rustfmt is unavailable' }
    & $cargo "+$rustToolchain" clippy --version
    if ($LASTEXITCODE) { throw 'clippy is unavailable' }
}
}

function Invoke-GitProbe([string[]]$Arguments) {
    $previousErrorAction=$ErrorActionPreference
    $ErrorActionPreference='Continue'
    try {
        $global:LASTEXITCODE=0
        $output=@(& git @Arguments 2>$null)
        $exitCode=$LASTEXITCODE
        $global:LASTEXITCODE=0
        return @{
            ExitCode=$exitCode
            Output=(($output -join "`n").Trim())
        }
    } catch {
        $global:LASTEXITCODE=0
        return @{
            ExitCode=1
            Output=''
        }
    } finally {
        $ErrorActionPreference=$previousErrorAction
    }
}
function Find-GitLockFiles([string]$GitDir) {
    if(-not (Test-Path -LiteralPath $GitDir -PathType Container)) { return @() }
    return @(Get-ChildItem -LiteralPath $GitDir -Filter '*.lock' -File -Recurse -ErrorAction SilentlyContinue)
}
function Test-FileLocked([string]$FilePath) {
    $stream=$null
    try {
        $stream=[IO.File]::Open($FilePath,[IO.FileMode]::Open,[IO.FileAccess]::ReadWrite,[IO.FileShare]::None)
        return $false
    } catch [IO.IOException] {
        return $true
    } catch [UnauthorizedAccessException] {
        return $true
    } finally {
        if($null -ne $stream) { $stream.Dispose() }
    }
}
function Test-ActiveGitProcess([string]$CheckoutPath) {
    $normalizedTarget=Get-NormalizedPath $CheckoutPath
    $slashTarget=$normalizedTarget.Replace('\','/')
    $normalizedRoot=(Get-NormalizedPath $root).Replace('\','/')
    $relativeTarget=''
    if($slashTarget.StartsWith("$normalizedRoot/",[StringComparison]::OrdinalIgnoreCase)) {
        $relativeTarget=$slashTarget.Substring($normalizedRoot.Length+1)
    }
    if([IO.Path]::DirectorySeparatorChar -eq '\') {
        try {
            $gitProcs=@(Get-CimInstance -ClassName Win32_Process -Filter "Name LIKE 'git%'" -ErrorAction Stop)
            foreach($proc in $gitProcs) {
                $cmdLine=[string]$proc.CommandLine
                if([string]::IsNullOrWhiteSpace($cmdLine)) { return $true }
                $normCmd=$cmdLine.Replace('\','/')
                if($normCmd.IndexOf($slashTarget,[StringComparison]::OrdinalIgnoreCase) -ge 0) { return $true }
                if((-not [string]::IsNullOrWhiteSpace($relativeTarget)) -and ($normCmd.IndexOf($relativeTarget,[StringComparison]::OrdinalIgnoreCase) -ge 0)) { return $true }
            }
            return $false
        } catch {
            return (@(Get-Process -Name 'git*' -ErrorAction SilentlyContinue).Count -gt 0)
        }
    }
    $gitProcs=@(Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.ProcessName -like 'git*' })
    foreach($proc in $gitProcs) {
        $procCmdPath="/proc/$($proc.Id)/cmdline"
        $procCwdPath="/proc/$($proc.Id)/cwd"
        if(-not (Test-Path -LiteralPath $procCmdPath)) { continue }
        try {
            $rawCmd=([IO.File]::ReadAllText($procCmdPath) -replace "`0",' ').Replace('\','/')
            if([string]::IsNullOrWhiteSpace($rawCmd)) { return $true }
            if($rawCmd.IndexOf($slashTarget,[StringComparison]::OrdinalIgnoreCase) -ge 0) { return $true }
            if((-not [string]::IsNullOrWhiteSpace($relativeTarget)) -and ($rawCmd.IndexOf($relativeTarget,[StringComparison]::OrdinalIgnoreCase) -ge 0)) { return $true }
            if(Test-Path -LiteralPath $procCwdPath) {
                $cwdItem=Get-Item -LiteralPath $procCwdPath -ErrorAction SilentlyContinue
                $cwdTarget=if($null -ne $cwdItem -and $cwdItem.Target){[string]($cwdItem.Target | Select-Object -First 1)}else{''}
                if((-not [string]::IsNullOrWhiteSpace($cwdTarget)) -and $cwdTarget.Replace('\','/').StartsWith($slashTarget,[StringComparison]::OrdinalIgnoreCase)) { return $true }
            }
        } catch {
            return $true
        }
    }
    return $false
}
function Get-GitLockState([IO.FileInfo]$LockFile,[string]$CheckoutPath,[int]$StaleLockSeconds=900) {
    $ageSeconds=([DateTime]::UtcNow-$LockFile.LastWriteTimeUtc).TotalSeconds
    if($ageSeconds -lt $StaleLockSeconds) {
        return @{
            Abandoned=$false
            Reason="lock file was modified $([Math]::Max(0,[int][Math]::Floor($ageSeconds)))s ago (stale threshold: ${StaleLockSeconds}s)"
        }
    }
    if(Test-FileLocked $LockFile.FullName) {
        return @{
            Abandoned=$false
            Reason='lock file is currently held open by another process'
        }
    }
    if(Test-ActiveGitProcess $CheckoutPath) {
        return @{
            Abandoned=$false
            Reason='an active Git process appears to be using this checkout'
        }
    }
    return @{
        Abandoned=$true
        Reason="lock file is $([int][Math]::Floor($ageSeconds))s old with no active handle or Git process"
    }
}
function Assert-NoActiveGitLocks([string]$NormalizedPath,[string]$PathLabel,[int]$StaleLockSeconds=900) {
    $gitMarker=Join-Path $NormalizedPath '.git'
    $lockFiles=@(Find-GitLockFiles $gitMarker)
    if($lockFiles.Count -eq 0) { return $false }
    foreach($lock in $lockFiles) {
        $lockState=Get-GitLockState $lock $NormalizedPath $StaleLockSeconds
        if(-not $lockState.Abandoned) {
            throw "Active Git lock detected in '$PathLabel' ($($lock.FullName)): $($lockState.Reason). Wait for the active Git process to finish or remove the stale lock manually."
        }
    }
    return $true
}
function Sync-PinnedRepository([string]$Url,[string]$TargetPath,[string]$Revision) {
    Assert-WorkPath $TargetPath 'source checkout'
    $remoteProbe=Invoke-GitProbe @('-C',$TargetPath,'remote','get-url','origin')
    if($remoteProbe.ExitCode -eq 0) {
        & git -C $TargetPath remote set-url origin $Url
        if ($LASTEXITCODE) { throw 'Dependency remote update failed' }
    } else {
        & git -C $TargetPath remote add origin $Url
        if ($LASTEXITCODE) { throw 'Dependency remote failed' }
    }
    & git -C $TargetPath fetch --depth 1 origin $Revision
    if ($LASTEXITCODE) { throw "Dependency fetch failed: $Url" }
    & git -C $TargetPath checkout --detach --force FETCH_HEAD
    if ($LASTEXITCODE) { throw 'Dependency checkout failed' }
    & git -C $TargetPath clean -fdx -q
    if ($LASTEXITCODE) { throw 'Dependency clean failed' }
    $headCheck=Invoke-GitProbe @('-C',$TargetPath,'rev-parse','--verify','HEAD^{commit}')
    if(($headCheck.ExitCode -ne 0) -or ($headCheck.Output -ne $Revision)) { throw 'Dependency revision mismatch' }
    $statusCheck=Invoke-GitProbe @('-C',$TargetPath,'status','--porcelain')
    if(($statusCheck.ExitCode -ne 0) -or (-not [string]::IsNullOrWhiteSpace($statusCheck.Output))) { throw 'Dependency checkout validation failed' }
}
function Restore-FreshManagedCheckout([string]$Url,[string]$NormalizedPath,[string]$PathLabel,[string]$Revision,[int]$StaleLockSeconds=900) {
    Assert-WorkPath $NormalizedPath 'source checkout'
    $parentDir=Split-Path -Parent $NormalizedPath
    $leafName=Split-Path -Leaf $NormalizedPath
    $stagingPath=Get-NormalizedPath (Join-Path $parentDir ('.'+$leafName+'.staging-'+[Guid]::NewGuid().ToString('N')))
    Assert-WorkPath $stagingPath 'source checkout staging'
    try {
        New-Item -ItemType Directory -Force $stagingPath | Out-Null
        & git -C $stagingPath init -q
        if ($LASTEXITCODE) { throw 'Dependency init failed' }
        Sync-PinnedRepository $Url $stagingPath $Revision
        if(Test-Path -LiteralPath $NormalizedPath) {
            $null=Assert-NoActiveGitLocks $NormalizedPath $PathLabel $StaleLockSeconds
            Remove-Item -LiteralPath $NormalizedPath -Recurse -Force
        }
        Move-Toolchain $stagingPath $NormalizedPath
    } finally {
        if(Test-Path -LiteralPath $stagingPath) {
            Remove-Item -LiteralPath $stagingPath -Recurse -Force
        }
    }
}
function Checkout-Pinned([string]$Url,[string]$Path,[string]$Revision,[int]$StaleLockSeconds=900) {
    Assert-WorkPath $Path 'source checkout'
    $normalizedPath=Get-NormalizedPath $Path
    $needsFresh=$true
    if(Test-Path -LiteralPath $normalizedPath) {
        $gitMarker=Join-Path $normalizedPath '.git'
        if((Test-Path -LiteralPath $normalizedPath -PathType Container) -and (Test-Path -LiteralPath $gitMarker -PathType Container)) {
            $hasAbandonedLock=Assert-NoActiveGitLocks $normalizedPath $Path $StaleLockSeconds
            if($hasAbandonedLock) {
                Write-Output "Source checkout has demonstrably abandoned Git lock(s); rebuilding managed checkout: $Path"
            } else {
                $insideProbe=Invoke-GitProbe @('-C',$normalizedPath,'rev-parse','--is-inside-work-tree')
                $statusProbe=if(($insideProbe.ExitCode -eq 0) -and ($insideProbe.Output -eq 'true')){Invoke-GitProbe @('-C',$normalizedPath,'status','--porcelain')}else{@{ExitCode=1;Output=''}}
                if(($insideProbe.ExitCode -eq 0) -and ($insideProbe.Output -eq 'true') -and ($statusProbe.ExitCode -eq 0)) {
                    $headRefProbe=Invoke-GitProbe @('-C',$normalizedPath,'rev-parse','--verify','HEAD')
                    if($headRefProbe.ExitCode -eq 0) {
                        $headCommitProbe=Invoke-GitProbe @('-C',$normalizedPath,'rev-parse','--verify','HEAD^{commit}')
                        if($headCommitProbe.ExitCode -eq 0) {
                            if(($headCommitProbe.Output -eq $Revision) -and [string]::IsNullOrWhiteSpace($statusProbe.Output)) {
                                Write-Output "Using cached source checkout: $Path ($Revision)"
                                return
                            }
                            $needsFresh=$false
                        } else {
                            Write-Output "Source checkout has unreadable HEAD metadata; rebuilding managed checkout: $Path"
                        }
                    } else {
                        $needsFresh=$false
                    }
                } else {
                    Write-Output "Source checkout metadata is unreadable or corrupt; rebuilding managed checkout: $Path"
                }
            }
        } else {
            Write-Output "Source checkout is partial or invalid; rebuilding managed checkout: $Path"
        }
    }
    if($needsFresh) {
        Restore-FreshManagedCheckout $Url $normalizedPath $Path $Revision $StaleLockSeconds
        return
    }
    try {
        Sync-PinnedRepository $Url $normalizedPath $Revision
    } catch {
        $null=Assert-NoActiveGitLocks $normalizedPath $Path $StaleLockSeconds
        Write-Output "Source checkout update failed ($($_.Exception.Message)); attempting bounded recovery with a fresh checkout: $Path"
        Restore-FreshManagedCheckout $Url $normalizedPath $Path $Revision $StaleLockSeconds
    }
}
function Reset-RoarProduct([string]$SourceRepo,[string]$ProductPath,[string]$Revision,[string]$PatchPath) {
    Assert-WorkPath $ProductPath 'ROAR product reset'
    $normalizedProduct=Get-NormalizedPath $ProductPath
    $expectedPatchHash=if(Test-Path -LiteralPath $PatchPath -PathType Leaf){(Get-FileHash -Algorithm SHA256 -LiteralPath $PatchPath).Hash.ToLowerInvariant()}else{$null}
    $stateFile=Join-Path $normalizedProduct '.git/merula-roar-state.json'
    $getDiffHash={
        param([string]$RepoDir)
        $tempDiff=Join-Path ([IO.Path]::GetTempPath()) ('merula-roar-diff-'+[Guid]::NewGuid().ToString('N')+'.tmp')
        try {
            $diffProbe=Invoke-GitProbe @('-C',$RepoDir,'diff','--binary',"--output=$tempDiff",'HEAD')
            if(($diffProbe.ExitCode -eq 0) -and (Test-Path -LiteralPath $tempDiff -PathType Leaf)) {
                return (Get-FileHash -Algorithm SHA256 -LiteralPath $tempDiff).Hash.ToLowerInvariant()
            }
            return $null
        } finally {
            if(Test-Path -LiteralPath $tempDiff) {
                Remove-Item -LiteralPath $tempDiff -Force -ErrorAction SilentlyContinue
            }
        }
    }
    if(Test-Path -LiteralPath $normalizedProduct) {
        $gitMarker=Join-Path $normalizedProduct '.git'
        if((Test-Path -LiteralPath $normalizedProduct -PathType Container) -and (Test-Path -LiteralPath $gitMarker -PathType Container)) {
            $hasAbandonedLock=Assert-NoActiveGitLocks $normalizedProduct $ProductPath
            if($hasAbandonedLock) {
                Write-Output "ROAR product checkout has demonstrably abandoned Git lock(s); rebuilding: $ProductPath"
            } elseif(($null -ne $expectedPatchHash) -and (Test-Path -LiteralPath $stateFile -PathType Leaf)) {
                $recordedState=$null
                try {
                    $recordedState=(Get-Content -LiteralPath $stateFile -Raw -Encoding Ascii) | ConvertFrom-Json
                } catch {
                    $recordedState=$null
                }
                if(($null -ne $recordedState) -and ($recordedState.revision -eq $Revision) -and ($recordedState.patchSha256 -eq $expectedPatchHash) -and (-not [string]::IsNullOrWhiteSpace([string]$recordedState.diffSha256))) {
                    $insideProbe=Invoke-GitProbe @('-C',$normalizedProduct,'rev-parse','--is-inside-work-tree')
                    $headProbe=if(($insideProbe.ExitCode -eq 0) -and ($insideProbe.Output -eq 'true')){Invoke-GitProbe @('-C',$normalizedProduct,'rev-parse','--verify','HEAD^{commit}')}else{@{ExitCode=1;Output=''}}
                    $untrackedProbe=if(($headProbe.ExitCode -eq 0) -and ($headProbe.Output -eq $Revision)){Invoke-GitProbe @('-C',$normalizedProduct,'ls-files','--others')}else{@{ExitCode=1;Output='dirty'}}
                    $stagedProbe=if(($untrackedProbe.ExitCode -eq 0) -and [string]::IsNullOrWhiteSpace($untrackedProbe.Output)){Invoke-GitProbe @('-C',$normalizedProduct,'diff','--cached','--name-only')}else{@{ExitCode=1;Output='dirty'}}
                    if(($stagedProbe.ExitCode -eq 0) -and [string]::IsNullOrWhiteSpace($stagedProbe.Output)) {
                        $actualDiffHash=& $getDiffHash $normalizedProduct
                        if(($null -ne $actualDiffHash) -and ($actualDiffHash -eq [string]$recordedState.diffSha256)) {
                            Write-Output "Using cached ROAR product checkout: $ProductPath ($Revision)"
                            return
                        }
                    }
                }
            }
        }
        Remove-Item -LiteralPath $normalizedProduct -Recurse -Force
    }
    & git clone --shared --no-checkout $SourceRepo $normalizedProduct
    if ($LASTEXITCODE) { throw 'ROAR product checkout failed' }
    & git -C $normalizedProduct checkout --detach $Revision
    if ($LASTEXITCODE) { throw 'ROAR pin checkout failed' }
    & git -C $normalizedProduct apply --ignore-space-change $PatchPath
    if ($LASTEXITCODE) { throw 'ROAR product patch failed' }
    if(($null -ne $expectedPatchHash) -and (Test-Path -LiteralPath (Join-Path $normalizedProduct '.git') -PathType Container)) {
        $appliedDiffHash=& $getDiffHash $normalizedProduct
        if($null -eq $appliedDiffHash) { throw 'ROAR product diff verification failed' }
        $stateJson=(@{
            revision=$Revision
            patchSha256=$expectedPatchHash
            diffSha256=$appliedDiffHash
        } | ConvertTo-Json -Compress)
        Set-Content -LiteralPath $stateFile -Value $stateJson -NoNewline -Encoding Ascii
    }
}
if($Stage -in @('All','Sources')) {
Checkout-Pinned 'https://github.com/TsudaKageyu/minhook.git' 'work/minhook' 'c3fcafdc10146beb5919319d0683e44e3c30d537'
Checkout-Pinned 'https://github.com/AOMediaCodec/roar.git' 'work/roar' 'b3051102efaab6a7c44399c9bc9f986a0f822a22'
Reset-RoarProduct 'work/roar' 'work/roar-product-1.1' 'b3051102efaab6a7c44399c9bc9f986a0f822a22' "$root/modules/croksor/patches/roar-1.1-validated.patch"
$cargo=Get-NormalizedPath (Join-Path $cargoHome 'bin/cargo.exe')
foreach ($manifest in @('modules/native-receiver/Cargo.toml','modules/croksor/Cargo.toml','modules/lsac-adapter/Cargo.toml','modules/binaural-renderer/Cargo.toml','modules/media-foundation/decoder/Cargo.toml')) {
    $registry=if($manifest -eq 'modules/croksor/Cargo.toml'){@('--config',"$root/tools/aoip/cargo-official-index.toml")}else{@()}
    & $cargo +1.97.1-x86_64-pc-windows-gnullvm @registry fetch --locked --target x86_64-pc-windows-gnullvm --manifest-path $manifest
    if ($LASTEXITCODE) { throw "Locked dependency fetch failed: $manifest" }
}
}
