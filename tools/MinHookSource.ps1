# Shared MinHook source pin and object compilation helper for CI and native builds.
# Third-party MinHook translation units compile separately without -Werror; callers
# must pass -isystem "$mh/include" when compiling first-party code against MinHook.
function Get-MinHookSourceSpec([string]$Root = '') {
    $relativeDirectory = 'work/minhook'
    $directory = if ([string]::IsNullOrWhiteSpace($Root)) {
        $relativeDirectory
    } else {
        Join-Path (Join-Path $Root 'work') 'minhook'
    }
    [pscustomobject]@{
        Url               = 'https://github.com/TsudaKageyu/minhook.git'
        Revision          = 'c3fcafdc10146beb5919319d0683e44e3c30d537'
        RelativeDirectory = $relativeDirectory
        Directory         = $directory
        Sources           = @('hook.c', 'buffer.c', 'trampoline.c', 'hde/hde64.c')
    }
}

function Resolve-MinHookDirectory {
    param(
        [string]$Root = '',
        [string]$MinHookDirectory = ''
    )

    $candidate = if ([string]::IsNullOrWhiteSpace($MinHookDirectory)) {
        (Get-MinHookSourceSpec $Root).Directory
    } elseif ([IO.Path]::IsPathRooted($MinHookDirectory) -or [string]::IsNullOrWhiteSpace($Root)) {
        $MinHookDirectory
    } else {
        Join-Path $Root $MinHookDirectory
    }
    return (Resolve-Path -LiteralPath $candidate).Path
}

function Build-MinHookObjects {
    param(
        [Parameter(Mandatory = $true)][string]$MinHookDirectory,
        [Parameter(Mandatory = $true)][string]$OutputDirectory,
        [Parameter(Mandatory = $true)][string]$Clang,
        [string]$ExpectedRevision = ''
    )

    $spec = Get-MinHookSourceSpec
    $revision = if ([string]::IsNullOrWhiteSpace($ExpectedRevision)) {
        $spec.Revision
    } else {
        $ExpectedRevision
    }
    $mh = (Resolve-Path -LiteralPath $MinHookDirectory).Path
    $head = & git -C $mh rev-parse HEAD
    if ($LASTEXITCODE -or (([string]$head).Trim() -ne $revision)) {
        throw 'MinHook revision mismatch'
    }

    $mhObjDir = Join-Path $OutputDirectory 'minhook-obj'
    New-Item -ItemType Directory -Force -Path $mhObjDir | Out-Null

    $mhObjs = @()
    foreach ($src in $spec.Sources) {
        $obj = Join-Path $mhObjDir (([IO.Path]::GetFileNameWithoutExtension($src)) + '.o')
        & $Clang -O2 -I "$mh/include" -c "$mh/src/$src" -o $obj
        if ($LASTEXITCODE) {
            throw "MinHook object build failed: $src"
        }
        $mhObjs += $obj
    }

    return $mhObjs
}
