# Modified by the Merula project, 2026-12-31. See MODIFICATIONS.md.
param(
    [Parameter(Mandatory = $true)]
    [ValidateSet('sonicom-chinese-east-asian-48k', 'sadie2-v2-2-human-48k', 'riec-east-asian-human-48k', 'hutubs-measured-44k')]
    [string]$PackId,
    [Parameter(Mandatory = $true)]
    [string]$Destination,
    [Parameter(Mandatory = $true)]
    [string]$StatusFile,
    [string]$CancelFile = '',
    [int]$MaxConcurrency = 6,
    [string]$BaseUrl = '',
    [int]$RetryBaseDelayMs = 2000,
    [string]$MetricsFile = ''
)

$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
[Net.ServicePointManager]::DefaultConnectionLimit = [Math]::Max([Net.ServicePointManager]::DefaultConnectionLimit, 16)
Add-Type -AssemblyName System.IO.Compression.FileSystem

$MaxConcurrency = [Math]::Min(12, [Math]::Max(1, $MaxConcurrency))
$RetryBaseDelayMs = [Math]::Max(0, $RetryBaseDelayMs)
$NormalizedBaseUrl = if ($BaseUrl) { $BaseUrl.TrimEnd('/') } else { '' }

$Hdf5Magic = [byte[]](0x89, 0x48, 0x44, 0x46, 0x0D, 0x0A, 0x1A, 0x0A)
$UserAgent = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) MerulaSofaCatalog/1.0'

$script:StatusWriteCount = 0
$script:StatusThrottleMs = 500
$script:LastStatusStopwatch = $null
$script:RunStopwatch = [System.Diagnostics.Stopwatch]::StartNew()

function Test-Cancelled {
    param(
        [hashtable]$SharedState = $null
    )
    if ($SharedState -and $SharedState.Cancelled) { return $true }
    if ($CancelFile -ne '' -and (Test-Path -LiteralPath $CancelFile)) {
        if ($SharedState) { $SharedState.Cancelled = $true }
        return $true
    }
    return $false
}

function Write-StatusJson {
    param(
        [string]$Status,
        [int]$Completed,
        [int]$Total,
        [string]$CurrentFile,
        [long]$DownloadedBytes,
        [string]$ErrorMessage = '',
        [switch]$Force
    )
    if (-not $Force -and $null -ne $script:LastStatusStopwatch -and $script:LastStatusStopwatch.ElapsedMilliseconds -lt $script:StatusThrottleMs) {
        return
    }
    $statusDir = Split-Path -Parent $StatusFile
    if ($statusDir -and -not (Test-Path -LiteralPath $statusDir)) {
        New-Item -ItemType Directory -Force -Path $statusDir | Out-Null
    }
    $payload = [ordered]@{
        packId          = $PackId
        status          = $Status
        completed       = $Completed
        total           = $Total
        currentFile     = $CurrentFile
        downloadedBytes = $DownloadedBytes
        destination     = $Destination
        error           = if ($ErrorMessage) { $ErrorMessage } else { $null }
    }
    $json = $payload | ConvertTo-Json -Compress -Depth 4
    $tmp = "$StatusFile.tmp.$PID"
    [System.IO.File]::WriteAllText($tmp, $json, [System.Text.UTF8Encoding]::new($false))
    Move-Item -LiteralPath $tmp -Destination $StatusFile -Force
    $script:StatusWriteCount++
    if ($null -eq $script:LastStatusStopwatch) {
        $script:LastStatusStopwatch = [System.Diagnostics.Stopwatch]::StartNew()
    } else {
        $script:LastStatusStopwatch.Restart()
    }
}

function Write-MetricsJson {
    param([int]$ExitCode)
    if (-not $MetricsFile) { return }
    try {
        $metricsDir = Split-Path -Parent $MetricsFile
        if ($metricsDir -and -not (Test-Path -LiteralPath $metricsDir)) {
            New-Item -ItemType Directory -Force -Path $metricsDir | Out-Null
        }
        $metrics = [ordered]@{
            packId           = $PackId
            maxConcurrency   = $MaxConcurrency
            statusWriteCount = $script:StatusWriteCount
            elapsedMs        = [long]$script:RunStopwatch.ElapsedMilliseconds
            exitCode         = $ExitCode
        }
        $json = $metrics | ConvertTo-Json -Compress -Depth 4
        [System.IO.File]::WriteAllText($MetricsFile, $json, [System.Text.UTF8Encoding]::new($false))
    } catch {
        # Best-effort test metrics write; never mask primary exit status.
    }
}

function Test-Hdf5File {
    param([string]$Path)
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { return $false }
    $info = Get-Item -LiteralPath $Path
    if ($info.Length -lt 1024) { return $false }
    $stream = [System.IO.File]::OpenRead($Path)
    try {
        $buf = New-Object byte[] 8
        $read = $stream.Read($buf, 0, 8)
        if ($read -ne 8) { return $false }
        for ($i = 0; $i -lt 8; $i++) {
            if ($buf[$i] -ne $Hdf5Magic[$i]) { return $false }
        }
        return $true
    } finally {
        $stream.Dispose()
    }
}

function Test-Hdf5Bytes {
    param([byte[]]$Bytes)
    if (-not $Bytes -or $Bytes.Length -lt 1024) { return $false }
    for ($i = 0; $i -lt 8; $i++) {
        if ($Bytes[$i] -ne $Hdf5Magic[$i]) { return $false }
    }
    return $true
}

function Invoke-DownloadFile {
    param(
        [string]$Url,
        [string]$TargetPath,
        [bool]$VerifyHdf5 = $true,
        [hashtable]$SharedState = $null
    )
    if ($VerifyHdf5 -and (Test-Hdf5File -Path $TargetPath)) {
        return (Get-Item -LiteralPath $TargetPath).Length
    }
    $partPath = "$TargetPath.part"
    if (Test-Path -LiteralPath $partPath) { Remove-Item -LiteralPath $partPath -Force }
    $lastError = $null
    $cancelWatch = [System.Diagnostics.Stopwatch]::StartNew()
    for ($attempt = 1; $attempt -le 3; $attempt++) {
        if ($SharedState -and $SharedState.Cancelled) { throw 'CANCELLED' }
        if ($CancelFile -ne '' -and (Test-Path -LiteralPath $CancelFile)) {
            if ($SharedState) { $SharedState.Cancelled = $true }
            throw 'CANCELLED'
        }
        $reqKey = $null
        $req = $null
        try {
            $req = [System.Net.HttpWebRequest]::Create($Url)
            $req.UserAgent = $UserAgent
            $req.Timeout = 60000
            $req.ReadWriteTimeout = 60000
            $req.AllowAutoRedirect = $true
            if ($SharedState -and $SharedState.ActiveRequests) {
                $reqKey = [Guid]::NewGuid().ToString('N')
                [void]$SharedState.ActiveRequests.TryAdd($reqKey, $req)
                if ($SharedState.Cancelled) {
                    try { $req.Abort() } catch {}
                    throw 'CANCELLED'
                }
            }
            $resp = $req.GetResponse()
            try {
                $inStream = $resp.GetResponseStream()
                $outStream = [System.IO.File]::Create($partPath)
                try {
                    $buffer = New-Object byte[] 131072
                    $totalRead = [long]0
                    while (($n = $inStream.Read($buffer, 0, $buffer.Length)) -gt 0) {
                        if ($SharedState -and $SharedState.Cancelled) { throw 'CANCELLED' }
                        if ($CancelFile -ne '' -and $cancelWatch.ElapsedMilliseconds -ge 250) {
                            $cancelWatch.Restart()
                            if (Test-Path -LiteralPath $CancelFile) {
                                if ($SharedState) { $SharedState.Cancelled = $true }
                                throw 'CANCELLED'
                            }
                        }
                        $outStream.Write($buffer, 0, $n)
                        $totalRead += $n
                    }
                } finally {
                    $outStream.Dispose()
                    $inStream.Dispose()
                }
            } finally {
                $resp.Dispose()
            }
            if ($SharedState -and $SharedState.Cancelled) { throw 'CANCELLED' }
            if ($VerifyHdf5 -and -not (Test-Hdf5File -Path $partPath)) {
                throw "Downloaded file failed HDF5 header verification: $TargetPath"
            }
            Move-Item -LiteralPath $partPath -Destination $TargetPath -Force
            return (Get-Item -LiteralPath $TargetPath).Length
        } catch {
            if (Test-Path -LiteralPath $partPath) { Remove-Item -LiteralPath $partPath -Force -ErrorAction SilentlyContinue }
            if ($_.Exception.Message -eq 'CANCELLED' -or ($SharedState -and $SharedState.Cancelled)) {
                throw 'CANCELLED'
            }
            if ($CancelFile -ne '' -and (Test-Path -LiteralPath $CancelFile)) {
                if ($SharedState) { $SharedState.Cancelled = $true }
                throw 'CANCELLED'
            }
            $lastError = $_.Exception.Message
            if ($attempt -lt 3) {
                $delayMs = [int]($RetryBaseDelayMs * [Math]::Pow(2, $attempt - 1))
                $slept = 0
                while ($slept -lt $delayMs) {
                    if ($SharedState -and $SharedState.Cancelled) { throw 'CANCELLED' }
                    if ($CancelFile -ne '' -and (Test-Path -LiteralPath $CancelFile)) {
                        if ($SharedState) { $SharedState.Cancelled = $true }
                        throw 'CANCELLED'
                    }
                    $slice = [Math]::Min(100, $delayMs - $slept)
                    Start-Sleep -Milliseconds $slice
                    $slept += $slice
                }
            }
        } finally {
            if ($reqKey -and $SharedState -and $SharedState.ActiveRequests) {
                $removed = $null
                [void]$SharedState.ActiveRequests.TryRemove($reqKey, [ref]$removed)
            }
        }
    }
    throw "Failed to download $Url ($lastError)"
}

function Invoke-DownloadText {
    param([string]$Url)
    $req = [System.Net.HttpWebRequest]::Create($Url)
    $req.UserAgent = $UserAgent
    $req.Timeout = 30000
    $req.ReadWriteTimeout = 30000
    $req.AllowAutoRedirect = $true
    $resp = $req.GetResponse()
    try {
        $reader = New-Object System.IO.StreamReader($resp.GetResponseStream(), [System.Text.Encoding]::UTF8, $true)
        try {
            return $reader.ReadToEnd()
        } finally {
            $reader.Dispose()
        }
    } finally {
        $resp.Dispose()
    }
}

function Remove-PartialDownloadArtifacts {
    param([string]$TargetDirectory)
    if (-not (Test-Path -LiteralPath $TargetDirectory)) { return }
    Get-ChildItem -LiteralPath $TargetDirectory -Filter '*.part' -File -ErrorAction SilentlyContinue | ForEach-Object {
        Remove-Item -LiteralPath $_.FullName -Force -ErrorAction SilentlyContinue
    }
    Get-ChildItem -LiteralPath $TargetDirectory -Filter '_H*_HRIR_SOFA.zip' -File -ErrorAction SilentlyContinue | ForEach-Object {
        Remove-Item -LiteralPath $_.FullName -Force -ErrorAction SilentlyContinue
    }
}

function Stop-ActiveRequests {
    param([hashtable]$SharedState)
    if (-not $SharedState -or -not $SharedState.ActiveRequests) { return }
    foreach ($activeReq in $SharedState.ActiveRequests.Values) {
        try {
            $activeReq.Abort()
        } catch {
        }
    }
}

function Invoke-ParallelDownloads {
    param(
        [Parameter(Mandatory = $true)]
        [object[]]$WorkItems,
        [int]$Total,
        [int]$InitialCompleted = 0,
        [long]$InitialDownloadedBytes = 0
    )

    $done = $InitialCompleted
    $downloadedBytes = $InitialDownloadedBytes

    if (-not $WorkItems -or $WorkItems.Count -eq 0) {
        return $downloadedBytes
    }

    $sharedState = [hashtable]::Synchronized(@{
        Cancelled      = $false
        ActiveRequests = New-Object 'System.Collections.Concurrent.ConcurrentDictionary[string, object]'
    })

    $iss = [System.Management.Automation.Runspaces.InitialSessionState]::CreateDefault()
    $iss.Commands.Add((New-Object System.Management.Automation.Runspaces.SessionStateFunctionEntry('Test-Hdf5File', ${function:Test-Hdf5File}.ToString())))
    $iss.Commands.Add((New-Object System.Management.Automation.Runspaces.SessionStateFunctionEntry('Test-Hdf5Bytes', ${function:Test-Hdf5Bytes}.ToString())))
    $iss.Commands.Add((New-Object System.Management.Automation.Runspaces.SessionStateFunctionEntry('Invoke-DownloadFile', ${function:Invoke-DownloadFile}.ToString())))
    $iss.Variables.Add((New-Object System.Management.Automation.Runspaces.SessionStateVariableEntry('Hdf5Magic', $Hdf5Magic, '')))
    $iss.Variables.Add((New-Object System.Management.Automation.Runspaces.SessionStateVariableEntry('UserAgent', $UserAgent, '')))
    $iss.Variables.Add((New-Object System.Management.Automation.Runspaces.SessionStateVariableEntry('CancelFile', $CancelFile, '')))
    $iss.Variables.Add((New-Object System.Management.Automation.Runspaces.SessionStateVariableEntry('RetryBaseDelayMs', $RetryBaseDelayMs, '')))

    $workerScript = {
        param($Item, $SharedState)
        $ErrorActionPreference = 'Stop'
        try {
            if ($SharedState.Cancelled) {
                return @{ Ok = $false; Cancelled = $true; Error = 'CANCELLED'; Bytes = [long]0; File = $Item.DisplayName }
            }
            if ($Item.Kind -eq 'sadie2-zip') {
                Add-Type -AssemblyName System.IO.Compression.FileSystem
                $zipPath = $Item.ZipPath
                $extractedBytes = [long]0
                try {
                    [void](Invoke-DownloadFile -Url $Item.Url -TargetPath $zipPath -VerifyHdf5 $false -SharedState $SharedState)
                    if ($SharedState.Cancelled) { throw 'CANCELLED' }
                    $zip = [System.IO.Compression.ZipFile]::OpenRead($zipPath)
                    try {
                        $entries = @($zip.Entries | Where-Object { $_.Name.ToLowerInvariant().EndsWith('.sofa') -and $_.Name.ToLowerInvariant().Contains('48k') })
                        if ($entries.Count -eq 0) {
                            $entries = @($zip.Entries | Where-Object { $_.Name.ToLowerInvariant().EndsWith('.sofa') })
                        }
                        $extracted = 0
                        foreach ($entry in $entries) {
                            if ($SharedState.Cancelled) { throw 'CANCELLED' }
                            $ms = New-Object System.IO.MemoryStream
                            $es = $entry.Open()
                            try { $es.CopyTo($ms) } finally { $es.Dispose() }
                            $raw = $ms.ToArray()
                            $ms.Dispose()
                            if (-not (Test-Hdf5Bytes -Bytes $raw)) { continue }
                            $outFile = Join-Path $Item.Destination $entry.Name
                            $outPart = "$outFile.part"
                            [System.IO.File]::WriteAllBytes($outPart, $raw)
                            Move-Item -LiteralPath $outPart -Destination $outFile -Force
                            $extractedBytes += $raw.Length
                            $extracted++
                        }
                        if ($extracted -eq 0) { throw "No valid 48 kHz SOFA file found in $($Item.ZipName)" }
                    } finally {
                        $zip.Dispose()
                    }
                } finally {
                    if (Test-Path -LiteralPath $zipPath) { Remove-Item -LiteralPath $zipPath -Force -ErrorAction SilentlyContinue }
                    $zipPart = "$zipPath.part"
                    if (Test-Path -LiteralPath $zipPart) { Remove-Item -LiteralPath $zipPart -Force -ErrorAction SilentlyContinue }
                }
                return @{ Ok = $true; Cancelled = $false; Error = ''; Bytes = $extractedBytes; File = $Item.DisplayName }
            } else {
                $bytes = Invoke-DownloadFile -Url $Item.Url -TargetPath $Item.TargetPath -VerifyHdf5 ([bool]$Item.VerifyHdf5) -SharedState $SharedState
                return @{ Ok = $true; Cancelled = $false; Error = ''; Bytes = [long]$bytes; File = $Item.DisplayName }
            }
        } catch {
            $msg = $_.Exception.Message
            $isCancel = ($msg -eq 'CANCELLED' -or $SharedState.Cancelled)
            return @{ Ok = $false; Cancelled = $isCancel; Error = $msg; Bytes = [long]0; File = $Item.DisplayName }
        }
    }

    $pool = [RunspaceFactory]::CreateRunspacePool(1, $MaxConcurrency, $iss, $Host)
    $pool.Open()
    $active = New-Object System.Collections.Generic.List[object]
    $nextIndex = 0
    $abortReason = $null
    $wasCancelled = $false
    $cancelPollWatch = [System.Diagnostics.Stopwatch]::StartNew()

    try {
        while ($nextIndex -lt $WorkItems.Count -or $active.Count -gt 0) {
            if ($cancelPollWatch.ElapsedMilliseconds -ge 100 -or $active.Count -eq 0) {
                $cancelPollWatch.Restart()
                if (Test-Cancelled -SharedState $sharedState) {
                    $wasCancelled = $true
                    break
                }
            }

            while ($nextIndex -lt $WorkItems.Count -and $active.Count -lt $MaxConcurrency -and -not $sharedState.Cancelled) {
                $item = $WorkItems[$nextIndex]
                $nextIndex++
                $ps = [powershell]::Create()
                $ps.RunspacePool = $pool
                [void]$ps.AddScript($workerScript).AddArgument($item).AddArgument($sharedState)
                $handle = $ps.BeginInvoke()
                $active.Add([pscustomobject]@{
                    PowerShell = $ps
                    Handle     = $handle
                    Item       = $item
                })
            }

            $completedAny = $false
            for ($i = $active.Count - 1; $i -ge 0; $i--) {
                $slot = $active[$i]
                if (-not $slot.Handle.IsCompleted) { continue }
                $completedAny = $true
                $active.RemoveAt($i)

                $res = $null
                $invokeError = $null
                try {
                    $output = $slot.PowerShell.EndInvoke($slot.Handle)
                    if ($output -and $output.Count -gt 0) {
                        $res = $output[$output.Count - 1]
                    } elseif ($slot.PowerShell.HadErrors -and $slot.PowerShell.Streams.Error.Count -gt 0) {
                        $invokeError = $slot.PowerShell.Streams.Error[0].Exception.Message
                    }
                } catch {
                    $invokeError = $_.Exception.Message
                    if ($_.Exception.InnerException -and $_.Exception.InnerException.Message) {
                        $invokeError = $_.Exception.InnerException.Message
                    }
                } finally {
                    $slot.PowerShell.Dispose()
                }

                if ($null -ne $invokeError) {
                    if ($invokeError -eq 'CANCELLED' -or (Test-Cancelled -SharedState $sharedState)) {
                        $wasCancelled = $true
                    } elseif ($null -eq $abortReason) {
                        $abortReason = $invokeError
                    }
                    $sharedState.Cancelled = $true
                    break
                }

                if ($null -eq $res -or -not $res.Ok) {
                    if (($res -and $res.Cancelled) -or (Test-Cancelled -SharedState $sharedState)) {
                        $wasCancelled = $true
                    } elseif ($null -eq $abortReason) {
                        $abortReason = if ($res -and $res.Error) { $res.Error } else { "Failed to download $($slot.Item.Url)" }
                    }
                    $sharedState.Cancelled = $true
                    break
                }

                $downloadedBytes += [long]$res.Bytes
                $done++
                Write-StatusJson -Status 'downloading' -Completed $done -Total $Total -CurrentFile $res.File -DownloadedBytes $downloadedBytes
            }

            if ($wasCancelled -or $null -ne $abortReason) {
                break
            }

            if (-not $completedAny) {
                Start-Sleep -Milliseconds 25
            }
        }

        if ($wasCancelled -or $null -ne $abortReason) {
            $sharedState.Cancelled = $true
            Stop-ActiveRequests -SharedState $sharedState
            foreach ($slot in $active) {
                try {
                    if (-not $slot.Handle.IsCompleted) {
                        $slot.PowerShell.Stop()
                    }
                } catch {
                } finally {
                    try { $slot.PowerShell.Dispose() } catch {}
                }
            }
            $active.Clear()
            Remove-PartialDownloadArtifacts -TargetDirectory $Destination
            if ($wasCancelled -or (Test-Cancelled)) {
                throw 'CANCELLED'
            }
            throw $abortReason
        }

        return $downloadedBytes
    } finally {
        foreach ($slot in $active) {
            try { $slot.PowerShell.Stop() } catch {}
            try { $slot.PowerShell.Dispose() } catch {}
        }
        try { $pool.Close() } catch {}
        try { $pool.Dispose() } catch {}
    }
}

$exitCode = 0
try {
    New-Item -ItemType Directory -Force -Path $Destination | Out-Null
    $downloadedBytes = [long]0
    Write-StatusJson -Status 'downloading' -Completed 0 -Total 0 -CurrentFile 'Preparing catalog...' -DownloadedBytes 0 -Force

    if ($PackId -eq 'sonicom-chinese-east-asian-48k') {
        $sonicomOrigin = if ($NormalizedBaseUrl) { $NormalizedBaseUrl } else { 'https://transfer.ic.ac.uk:9090' }
        $metaUrl = "$sonicomOrigin/2022_SONICOM-HRTF-DATASET/metadata_and_readme/metadata.csv"
        $metaText = Invoke-DownloadText -Url $metaUrl
        [System.IO.File]::WriteAllText((Join-Path $Destination 'metadata.csv'), $metaText, [System.Text.UTF8Encoding]::new($false))
        $rows = $metaText | ConvertFrom-Csv
        $subjects = New-Object System.Collections.Generic.List[object]
        foreach ($row in $rows) {
            $sid = ([string]$row.Subject).Trim()
            $eth = ([string]$row.'Ethnic group').Trim()
            $hrtf = ([string]$row.HRTF).Trim().ToUpperInvariant()
            if (-not $sid.StartsWith('P') -or $hrtf -ne 'TRUE') { continue }
            $el = $eth.ToLowerInvariant()
            if ($el.Contains('south east asian')) { continue }
            $isCn = $el.Contains('chinese')
            $isEa = $el.Contains('taiwan') -or $el.Contains('korean') -or $el.Contains('japanese') -or $el.Contains('uyghur') -or $el.EndsWith('east asian')
            if ($isCn -or $isEa) {
                $subjects.Add([pscustomobject]@{
                    Subject     = $sid
                    Group       = if ($isCn) { 'Chinese' } else { 'EastAsian' }
                    EthnicGroup = $eth
                    Sex         = ([string]$row.'Sex at birth').Trim()
                    Age         = ([string]$row.Age).Trim()
                    File        = "${sid}_FreeFieldComp_48kHz.sofa"
                })
            }
        }
        if ($subjects.Count -eq 0) { throw 'No Chinese or East Asian HRTF subjects matched in SONICOM metadata.csv' }
        $subjects | Export-Csv -LiteralPath (Join-Path $Destination 'east-asian-subjects.csv') -NoTypeInformation -Encoding UTF8
        $workItems = New-Object System.Collections.Generic.List[object]
        foreach ($item in $subjects) {
            $fname = $item.File
            $workItems.Add([pscustomobject]@{
                Kind        = 'file'
                Url         = "$sonicomOrigin/2022_SONICOM-HRTF-DATASET/$($item.Subject)/HRTF/HRTF/48kHz/$fname"
                TargetPath  = Join-Path $Destination $fname
                DisplayName = $fname
                VerifyHdf5  = $true
            })
        }
        $downloadedBytes = Invoke-ParallelDownloads -WorkItems $workItems.ToArray() -Total $subjects.Count -InitialCompleted 0 -InitialDownloadedBytes $downloadedBytes
    } elseif ($PackId -eq 'sadie2-v2-2-human-48k') {
        $zenodoOrigin = if ($NormalizedBaseUrl) { $NormalizedBaseUrl } else { 'https://zenodo.org' }
        $subjects = 3..20 | ForEach-Object { "H$_" }
        $total = $subjects.Count
        $done = 0
        $workItems = New-Object System.Collections.Generic.List[object]
        foreach ($subj in $subjects) {
            if (Test-Cancelled) { throw 'CANCELLED' }
            $existing = Get-ChildItem -LiteralPath $Destination -Filter "${subj}_*48K*.sofa" -ErrorAction SilentlyContinue | Select-Object -First 1
            if ($existing -and (Test-Hdf5File -Path $existing.FullName)) {
                $downloadedBytes += $existing.Length
                $done++
                Write-StatusJson -Status 'downloading' -Completed $done -Total $total -CurrentFile $existing.Name -DownloadedBytes $downloadedBytes
                continue
            }
            $zipName = "_${subj}_HRIR_SOFA.zip"
            $workItems.Add([pscustomobject]@{
                Kind        = 'sadie2-zip'
                Subject     = $subj
                Url         = "$zenodoOrigin/records/12092466/files/${subj}_HRIR_SOFA.zip?download=1"
                ZipName     = $zipName
                ZipPath     = Join-Path $Destination $zipName
                Destination = $Destination
                DisplayName = "${subj}_48K.sofa"
            })
        }
        if ($workItems.Count -gt 0) {
            $downloadedBytes = Invoke-ParallelDownloads -WorkItems $workItems.ToArray() -Total $total -InitialCompleted $done -InitialDownloadedBytes $downloadedBytes
        }
    } elseif ($PackId -eq 'riec-east-asian-human-48k') {
        $riecOrigin = if ($NormalizedBaseUrl) { $NormalizedBaseUrl } else { 'https://www.riec.tohoku.ac.jp' }
        $ids = @(1..105 | Where-Object { $_ -ne 46 -and $_ -ne 80 })
        $workItems = New-Object System.Collections.Generic.List[object]
        foreach ($idx in $ids) {
            $fname = 'RIEC_hrir_subject_{0:D3}.sofa' -f $idx
            $workItems.Add([pscustomobject]@{
                Kind        = 'file'
                Url         = "$riecOrigin/pub/hrtf/data/$fname"
                TargetPath  = Join-Path $Destination $fname
                DisplayName = $fname
                VerifyHdf5  = $true
            })
        }
        $downloadedBytes = Invoke-ParallelDownloads -WorkItems $workItems.ToArray() -Total $ids.Count -InitialCompleted 0 -InitialDownloadedBytes $downloadedBytes
    } elseif ($PackId -eq 'hutubs-measured-44k') {
        $hutubsOrigin = if ($NormalizedBaseUrl) { $NormalizedBaseUrl } else { 'https://depositonce.tu-berlin.de' }
        $existingCount = @(Get-ChildItem -LiteralPath $Destination -Filter '*_HRIRs_measured.sofa' -ErrorAction SilentlyContinue).Count
        if ($existingCount -ge 90) {
            $downloadedBytes = (Get-ChildItem -LiteralPath $Destination -Filter '*_HRIRs_measured.sofa' | Measure-Object -Property Length -Sum).Sum
            Write-StatusJson -Status 'downloaded' -Completed $existingCount -Total $existingCount -CurrentFile 'HUTUBS measured HRIRs' -DownloadedBytes $downloadedBytes -Force
            Write-MetricsJson -ExitCode 0
            exit 0
        }
        $zipPath = Join-Path $Destination '_HUTUBS_HRIRs.zip'
        Write-StatusJson -Status 'downloading' -Completed 0 -Total 96 -CurrentFile 'HRIRs.zip' -DownloadedBytes 0
        $primaryUrl = "$hutubsOrigin/bitstreams/9f8b8874-c567-43fa-9085-eac010599a66/download"
        $fallbackUrl = "$hutubsOrigin/server/api/core/bitstreams/9f8b8874-c567-43fa-9085-eac010599a66/content"
        try {
            [void](Invoke-DownloadFile -Url $primaryUrl -TargetPath $zipPath -VerifyHdf5 $false)
            $testSig = New-Object byte[] 2
            $fs = [System.IO.File]::OpenRead($zipPath)
            try { [void]$fs.Read($testSig, 0, 2) } finally { $fs.Dispose() }
            if ($testSig[0] -ne 0x50 -or $testSig[1] -ne 0x4B) { throw 'Primary URL did not return a ZIP archive' }
        } catch {
            if ($_.Exception.Message -eq 'CANCELLED') { throw 'CANCELLED' }
            [void](Invoke-DownloadFile -Url $fallbackUrl -TargetPath $zipPath -VerifyHdf5 $false)
        }
        try {
            Write-StatusJson -Status 'extracting' -Completed 0 -Total 96 -CurrentFile 'HRIRs.zip' -DownloadedBytes 0 -Force
            $zip = [System.IO.Compression.ZipFile]::OpenRead($zipPath)
            try {
                $entries = @($zip.Entries | Where-Object { $_.Name -like '*_HRIRs_measured.sofa' })
                if ($entries.Count -eq 0) {
                    $entries = @($zip.Entries | Where-Object { $_.Name.ToLowerInvariant().EndsWith('.sofa') })
                }
                $total = $entries.Count
                $done = 0
                foreach ($entry in $entries) {
                    if (Test-Cancelled) { throw 'CANCELLED' }
                    $ms = New-Object System.IO.MemoryStream
                    $es = $entry.Open()
                    try { $es.CopyTo($ms) } finally { $es.Dispose() }
                    $raw = $ms.ToArray()
                    $ms.Dispose()
                    if (-not (Test-Hdf5Bytes -Bytes $raw)) { continue }
                    $outFile = Join-Path $Destination $entry.Name
                    [System.IO.File]::WriteAllBytes($outFile, $raw)
                    $downloadedBytes += $raw.Length
                    $done++
                    if (($done % 4) -eq 0 -or $done -eq $total) {
                        Write-StatusJson -Status 'extracting' -Completed $done -Total $total -CurrentFile $entry.Name -DownloadedBytes $downloadedBytes
                    }
                }
                if ($done -eq 0) { throw 'No valid measured SOFA files extracted from HUTUBS HRIRs.zip' }
            } finally {
                $zip.Dispose()
            }
        } finally {
            if (Test-Path -LiteralPath $zipPath) { Remove-Item -LiteralPath $zipPath -Force }
        }
    }

    $sofaFiles = @(Get-ChildItem -LiteralPath $Destination -Filter '*.sofa' -ErrorAction SilentlyContinue)
    Write-StatusJson -Status 'downloaded' -Completed $sofaFiles.Count -Total $sofaFiles.Count -CurrentFile '' -DownloadedBytes $downloadedBytes -Force
    $exitCode = 0
} catch {
    Remove-PartialDownloadArtifacts -TargetDirectory $Destination
    if ($_.Exception.Message -eq 'CANCELLED') {
        Write-StatusJson -Status 'cancelled' -Completed 0 -Total 0 -CurrentFile '' -DownloadedBytes 0 -ErrorMessage '' -Force
        $exitCode = 2
    } else {
        Write-StatusJson -Status 'failed' -Completed 0 -Total 0 -CurrentFile '' -DownloadedBytes 0 -ErrorMessage $_.Exception.Message -Force
        Write-Error $_.Exception.Message
        $exitCode = 1
    }
} finally {
    Write-MetricsJson -ExitCode $exitCode
}
exit $exitCode
