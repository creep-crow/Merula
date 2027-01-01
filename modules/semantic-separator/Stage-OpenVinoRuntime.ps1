param(
    [Parameter(Mandatory = $true)][string]$OpenVinoDir,
    [Parameter(Mandatory = $true)][string]$TargetDirectory,
    [ValidateSet('Npu', 'Cpu', 'Gpu')][string]$Backend = 'Npu',
    [switch]$IncludeStandbyCpu
)
$ErrorActionPreference = 'Stop'

if ([string]::IsNullOrWhiteSpace($OpenVinoDir)) {
    throw 'OpenVINO directory must be specified via -OpenVinoDir.'
}
if ([string]::IsNullOrWhiteSpace($TargetDirectory)) {
    throw 'Target directory must be specified via -TargetDirectory.'
}

$libsDir = Join-Path $OpenVinoDir 'libs'
if (-not (Test-Path -LiteralPath $libsDir -PathType Container)) {
    throw "OpenVINO libs directory not found: $libsDir"
}

$coreDlls = @(
    'openvino_c.dll',
    'openvino.dll',
    'openvino_onnx_frontend.dll',
    'openvino_ir_frontend.dll',
    'tbb12.dll',
    'tbbbind_2_5.dll',
    'tbbmalloc.dll',
    'tbbmalloc_proxy.dll'
)

$plugins = @()
if ($IncludeStandbyCpu -or $Backend -eq 'Cpu') {
    $plugins += 'openvino_intel_cpu_plugin.dll'
}
if ($Backend -eq 'Gpu') {
    $plugins += 'openvino_intel_gpu_plugin.dll'
} elseif ($Backend -eq 'Npu') {
    $plugins += @(
        'openvino_intel_npu_plugin.dll',
        'openvino_intel_npu_compiler.dll',
        'openvino_intel_npu_compiler_loader.dll',
        'openvino_intel_npu_vm_runtime.dll'
    )
}

$requiredDlls = $coreDlls + $plugins
$missing = @()
foreach ($name in $requiredDlls) {
    $sourcePath = Join-Path $libsDir $name
    if (-not (Test-Path -LiteralPath $sourcePath -PathType Leaf)) {
        $missing += $name
    }
}
if ($missing.Count -gt 0) {
    $missingList = $missing -join ', '
    throw "OpenVINO runtime directory '$libsDir' is missing required DLL(s): $missingList"
}

New-Item -ItemType Directory -Force -Path $TargetDirectory | Out-Null
foreach ($name in $requiredDlls) {
    Copy-Item -LiteralPath (Join-Path $libsDir $name) -Destination $TargetDirectory -Force
}
