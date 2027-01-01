$ErrorActionPreference = 'Stop'

$helper = Join-Path $PSScriptRoot 'Stage-OpenVinoRuntime.ps1'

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

function Assert-StagedDlls([string]$TargetDir, [string[]]$ExpectedNames, [string]$SourceLibsDir, [string]$Context) {
    $actual = @(Get-ChildItem -LiteralPath $TargetDir -File | ForEach-Object { $_.Name } | Sort-Object)
    $expected = @($ExpectedNames | Sort-Object)
    if (($actual -join '|') -ne ($expected -join '|')) {
        throw "$Context. Expected DLLs [$($expected -join ', ')], got [$($actual -join ', ')]."
    }
    foreach ($name in $expected) {
        $srcContent = Get-Content -LiteralPath (Join-Path $SourceLibsDir $name) -Raw
        $dstContent = Get-Content -LiteralPath (Join-Path $TargetDir $name) -Raw
        if ($dstContent -ne $srcContent) {
            throw "$Context. Copied content mismatch for '$name'."
        }
    }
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
$npuDlls = @(
    'openvino_intel_npu_plugin.dll',
    'openvino_intel_npu_compiler.dll',
    'openvino_intel_npu_compiler_loader.dll',
    'openvino_intel_npu_vm_runtime.dll'
)
$cpuDll = 'openvino_intel_cpu_plugin.dll'
$gpuDll = 'openvino_intel_gpu_plugin.dll'

$tempRoot = Join-Path ([IO.Path]::GetTempPath()) ('nsp-stage-openvino-' + [Guid]::NewGuid().ToString('N'))

try {
    $fakeOv = Join-Path $tempRoot 'openvino'
    $fakeLibs = Join-Path $fakeOv 'libs'
    New-Item -ItemType Directory -Path $fakeLibs -Force | Out-Null

    foreach ($name in ($coreDlls + $npuDlls + @($cpuDll, $gpuDll, 'unrelated.dll'))) {
        Set-Content -LiteralPath (Join-Path $fakeLibs $name) -Value "payload-$name" -NoNewline
    }

    # 1. Npu without -IncludeStandbyCpu (Build-DeadlineProbe.ps1): exact 12 DLLs, no CPU plugin
    $outDeadline = Join-Path $tempRoot 'out-deadline'
    & $helper -OpenVinoDir $fakeOv -TargetDirectory $outDeadline -Backend Npu
    Assert-StagedDlls $outDeadline ($coreDlls + $npuDlls) $fakeLibs 'DeadlineProbe NPU staging should copy exact 12 DLLs without CPU plugin'

    # 2. Npu with -IncludeStandbyCpu (Build-JointLive.ps1 default / -PortableNpu): exact 13 DLLs
    $outJointNpu = Join-Path $tempRoot 'out-joint-npu'
    & $helper -OpenVinoDir $fakeOv -TargetDirectory $outJointNpu -Backend Npu -IncludeStandbyCpu
    Assert-StagedDlls $outJointNpu ($coreDlls + $npuDlls + @($cpuDll)) $fakeLibs 'JointLive NPU staging should copy exact 13 DLLs with standby CPU plugin'

    # 3. Cpu with -IncludeStandbyCpu (Build-JointLive.ps1 -Cpu): exact 9 DLLs
    $outJointCpu = Join-Path $tempRoot 'out-joint-cpu'
    & $helper -OpenVinoDir $fakeOv -TargetDirectory $outJointCpu -Backend Cpu -IncludeStandbyCpu
    Assert-StagedDlls $outJointCpu ($coreDlls + @($cpuDll)) $fakeLibs 'JointLive CPU staging should copy exact 9 DLLs'

    # 4. Cpu without -IncludeStandbyCpu: exact 9 DLLs
    $outCpuOnly = Join-Path $tempRoot 'out-cpu-only'
    & $helper -OpenVinoDir $fakeOv -TargetDirectory $outCpuOnly -Backend Cpu
    Assert-StagedDlls $outCpuOnly ($coreDlls + @($cpuDll)) $fakeLibs 'CPU backend staging should copy exact 9 DLLs'

    # 5. Gpu with -IncludeStandbyCpu (Build-JointLive.ps1 -Gpu): exact 10 DLLs
    $outJointGpu = Join-Path $tempRoot 'out-joint-gpu'
    & $helper -OpenVinoDir $fakeOv -TargetDirectory $outJointGpu -Backend Gpu -IncludeStandbyCpu
    Assert-StagedDlls $outJointGpu ($coreDlls + @($cpuDll, $gpuDll)) $fakeLibs 'JointLive GPU staging should copy exact 10 DLLs with standby CPU plugin'

    # 6. Gpu without -IncludeStandbyCpu: exact 9 DLLs (no CPU plugin)
    $outGpuOnly = Join-Path $tempRoot 'out-gpu-only'
    & $helper -OpenVinoDir $fakeOv -TargetDirectory $outGpuOnly -Backend Gpu
    Assert-StagedDlls $outGpuOnly ($coreDlls + @($gpuDll)) $fakeLibs 'GPU-only staging should copy exact 9 DLLs without CPU plugin'

    # 7. Missing libs directory throws clear error
    Assert-Throws {
        & $helper -OpenVinoDir (Join-Path $tempRoot 'missing-ov') -TargetDirectory (Join-Path $tempRoot 'out-missing-ov') -Backend Npu
    } @('OpenVINO libs directory not found') 'Missing OpenVINO libs directory should throw'

    # 8. Missing required DLLs throws listing missing DLL names without staging partial output
    $partialOv = Join-Path $tempRoot 'partial-ov'
    $partialLibs = Join-Path $partialOv 'libs'
    New-Item -ItemType Directory -Path $partialLibs -Force | Out-Null
    foreach ($name in ($coreDlls | Where-Object { $_ -ne 'tbb12.dll' })) {
        Set-Content -LiteralPath (Join-Path $partialLibs $name) -Value "payload-$name" -NoNewline
    }
    $outPartial = Join-Path $tempRoot 'out-partial'
    Assert-Throws {
        & $helper -OpenVinoDir $partialOv -TargetDirectory $outPartial -Backend Gpu -IncludeStandbyCpu
    } @('tbb12.dll', 'openvino_intel_cpu_plugin.dll', 'openvino_intel_gpu_plugin.dll') 'Missing required DLLs should throw with missing names'
    if (Test-Path -LiteralPath $outPartial) {
        throw 'Staging should fail before creating target directory when required DLLs are missing'
    }

    # 9. Invalid backend is rejected by parameter validation
    Assert-Throws {
        & $helper -OpenVinoDir $fakeOv -TargetDirectory (Join-Path $tempRoot 'out-invalid') -Backend 'DirectML'
    } @('DirectML') 'Invalid -Backend should be rejected'

    Write-Output 'Stage-OpenVinoRuntime.ps1 regression tests passed.'
} finally {
    if (Test-Path -LiteralPath $tempRoot) {
        Remove-Item -LiteralPath $tempRoot -Recurse -Force
    }
}
