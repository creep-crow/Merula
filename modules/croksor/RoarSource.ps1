# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
# Keep the CI bootstrap and the standalone bridge build on one ordered stack.
function Get-RoarSourceSpec([string]$Root) {
    $work=Join-Path $Root 'work'
    $layers='host','recovery','realtime','silence','reuse','lookup','opt5'
    [pscustomobject]@{
        Revision='9db9db327af0e578e0098fa4176cdb98f34b90bb'
        Source=Join-Path $work 'roar-1.2.1'
        Product=Join-Path $work 'roar-product-1.2.1'
        Patches=@(foreach($layer in $layers) {
            Join-Path $Root "modules/croksor/patches/roar-1.2.1-$layer.patch"
        })
    }
}

# Check the parent before looking inside a checkout. Never follow a directory
# junction when replacing the CI cache, including one nested in a partial clone.
function Assert-RoarDirectory([string]$Path) {
    $parent=Get-Item -Force -LiteralPath (Split-Path -Parent $Path)
    if($parent.Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw "Refusing a linked ROAR parent: $parent"
    }
    if(-not (Test-Path -LiteralPath $Path)) { return }
    $pending=New-Object 'System.Collections.Generic.Stack[System.IO.FileSystemInfo]'
    $pending.Push((Get-Item -Force -LiteralPath $Path))
    while($pending.Count) {
        $entry=$pending.Pop()
        if($entry.Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw "Refusing a linked ROAR checkout entry: $($entry.FullName)"
        }
        if($entry -is [IO.DirectoryInfo]) {
            foreach($child in $entry.EnumerateFileSystemInfos()) { $pending.Push($child) }
        }
    }
}

function Invoke-RoarGit([string]$Path,[string[]]$Arguments) {
    & git -C $Path -c core.autocrlf=false @Arguments
    if($LASTEXITCODE) { throw "ROAR git $($Arguments -join ' ') failed in '$Path'" }
}

function Test-RoarIndexMatches([string]$Path) {
    # Deliberately omit --exclude-standard. Ignored files also enter source ZIPs.
    if(Invoke-RoarGit $Path @('ls-files','--others')) { return $false }
    return -not (Invoke-RoarGit $Path @('diff','--name-only','--no-ext-diff','--no-textconv'))
}

function Sync-RoarProductTree($Spec,[string]$Path,[switch]$CheckOnly) {
    Assert-RoarDirectory $Path
    if(-not (Test-Path -LiteralPath (Join-Path $Path '.git') -PathType Container)) {
        throw "ROAR product is not an independent Git checkout: $Path"
    }
    if((Invoke-RoarGit $Path @('rev-parse','--verify','HEAD^{commit}')) -ne $Spec.Revision) {
        throw 'ROAR product checkout differs from the validated pin'
    }
    # Build the expected tree independently of the checkout's index. A reverse
    # apply alone cannot catch edits to other lines or unrelated source files.
    $previousIndex=$env:GIT_INDEX_FILE
    $index=Join-Path $Path ('.git/merula-index-'+[Guid]::NewGuid().ToString('N'))
    try {
        # The staged tree always remains at the upstream pin, even when the
        # working tree is fully patched. Never inspect the caller's index.
        $env:GIT_INDEX_FILE=$null
        if(Invoke-RoarGit $Path @('diff','--cached','--name-only','--no-ext-diff','--no-textconv','HEAD')) {
            throw 'ROAR product checkout has unexpected staged changes'
        }
        $env:GIT_INDEX_FILE=$index
        $base=Invoke-RoarGit $Path @('rev-parse','--verify','HEAD^{tree}')
        Invoke-RoarGit $Path @('read-tree',$base)
        foreach($patch in $Spec.Patches) {
            Invoke-RoarGit $Path @('apply','--cached',$patch)
        }
        $expected=Invoke-RoarGit $Path @('write-tree')
        $matches=Test-RoarIndexMatches $Path
        for($i=$Spec.Patches.Count-1;$i -ge 0;$i--) {
            Invoke-RoarGit $Path @('apply','--cached','--reverse',$Spec.Patches[$i])
        }
        if((Invoke-RoarGit $Path @('write-tree')) -ne $base) {
            throw 'ROAR patch reversal did not restore the pinned tree'
        }
        if($CheckOnly) { return $matches }
        if($matches) { return }
        if(-not (Test-RoarIndexMatches $Path)) {
            throw 'ROAR product checkout has unexpected changes or an incomplete patch stack'
        }
        # Only a pristine pin can be updated in place. Do this after proving
        # that the entire forward and reverse stack applies.
        Invoke-RoarGit $Path @('read-tree','-m','-u',$base,$expected)
        if(-not (Test-RoarIndexMatches $Path)) {
            throw 'ROAR product tree does not match the complete patch stack'
        }
    } finally {
        $env:GIT_INDEX_FILE=$previousIndex
        if(Test-Path -LiteralPath $index) { Remove-Item -LiteralPath $index -Force }
    }
}

function New-RoarStagingCheckout($Spec) {
    Assert-RoarDirectory $Spec.Source
    if(-not (Test-Path -LiteralPath (Join-Path $Spec.Source '.git') -PathType Container)) {
        throw 'Missing ROAR source checkout. Run Prepare-Windows.ps1 -Stage Sources.'
    }
    $parent=Split-Path -Parent $Spec.Product
    $leaf=Split-Path -Leaf $Spec.Product
    $stage=Join-Path $parent ('.'+$leaf+'.staging-'+[Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $stage | Out-Null
    $previousIndex=$env:GIT_INDEX_FILE
    try {
        $env:GIT_INDEX_FILE=$null
        # Avoid Git alternates and shared object files. Refreshing the source
        # cache must never invalidate an already validated product checkout.
        Invoke-RoarGit $parent @('clone','-q','--no-hardlinks','--no-checkout','-c','core.autocrlf=false',$Spec.Source,$stage)
        Invoke-RoarGit $stage @('checkout','-q','--detach',$Spec.Revision)
        Sync-RoarProductTree $Spec $stage
        return $stage
    } catch {
        Remove-Item -LiteralPath $stage -Recurse -Force
        throw
    } finally {
        $env:GIT_INDEX_FILE=$previousIndex
    }
}
