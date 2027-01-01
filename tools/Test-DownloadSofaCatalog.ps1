# Modified by the Merula project, 2026-12-31. See MODIFICATIONS.md.
$ErrorActionPreference = 'Stop'

Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

$repoRoot = (Resolve-Path "$PSScriptRoot/..").Path
$downloaderScript = Join-Path $repoRoot 'modules/zig-scheduler/Download-SofaCatalog.ps1'
if (-not (Test-Path -LiteralPath $downloaderScript)) {
    throw "Downloader script not found: $downloaderScript"
}

if (-not ('MerulaTest.MockSofaCatalogServer' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Collections.Concurrent;
using System.IO;
using System.Net;
using System.Text;
using System.Threading;

namespace MerulaTest
{
    public sealed class MockSofaCatalogServer : IDisposable
    {
        private readonly HttpListener _listener;
        private readonly string _prefix;
        private readonly ConcurrentDictionary<string, byte[]> _routes = new ConcurrentDictionary<string, byte[]>(StringComparer.OrdinalIgnoreCase);
        private readonly ConcurrentDictionary<string, int> _failCounts = new ConcurrentDictionary<string, int>(StringComparer.OrdinalIgnoreCase);
        private readonly ConcurrentDictionary<string, int> _requestCounts = new ConcurrentDictionary<string, int>(StringComparer.OrdinalIgnoreCase);
        private readonly Thread _acceptThread;
        private volatile bool _running;
        private int _delayMs;
        private int _activeRequests;
        private int _peakConcurrency;
        private int _totalRequests;

        public MockSofaCatalogServer(int port)
        {
            _prefix = "http://localhost:" + port + "/";
            _listener = new HttpListener();
            _listener.Prefixes.Add(_prefix);
            _listener.Start();
            _running = true;
            _acceptThread = new Thread(AcceptLoop);
            _acceptThread.IsBackground = true;
            _acceptThread.Start();
        }

        public string BaseUrl
        {
            get { return _prefix.TrimEnd('/'); }
        }

        public int DelayMs
        {
            get { return _delayMs; }
            set { _delayMs = value; }
        }

        public int PeakConcurrency
        {
            get { return Volatile.Read(ref _peakConcurrency); }
        }

        public int TotalRequests
        {
            get { return Volatile.Read(ref _totalRequests); }
        }

        public void SetRoute(string path, byte[] payload)
        {
            _routes[path] = payload;
        }

        public void SetFailCount(string path, int remainingFailures)
        {
            _failCounts[path] = remainingFailures;
        }

        public void ClearFailures()
        {
            _failCounts.Clear();
        }

        public void ResetStats()
        {
            Interlocked.Exchange(ref _activeRequests, 0);
            Interlocked.Exchange(ref _peakConcurrency, 0);
            Interlocked.Exchange(ref _totalRequests, 0);
            _requestCounts.Clear();
        }

        public int GetRequestCount(string path)
        {
            int count;
            return _requestCounts.TryGetValue(path, out count) ? count : 0;
        }

        private void AcceptLoop()
        {
            while (_running)
            {
                HttpListenerContext ctx = null;
                try
                {
                    ctx = _listener.GetContext();
                }
                catch
                {
                    if (!_running) break;
                    continue;
                }
                ThreadPool.QueueUserWorkItem(HandleRequest, ctx);
            }
        }

        private void HandleRequest(object state)
        {
            HttpListenerContext ctx = (HttpListenerContext)state;
            int current = Interlocked.Increment(ref _activeRequests);
            Interlocked.Increment(ref _totalRequests);
            UpdatePeak(current);

            try
            {
                string path = ctx.Request.Url.AbsolutePath;
                _requestCounts.AddOrUpdate(path, 1, delegate(string k, int prev) { return prev + 1; });

                int delay = _delayMs;
                if (delay > 0)
                {
                    Thread.Sleep(delay);
                }

                int remainingFail;
                if (_failCounts.TryGetValue(path, out remainingFail) && remainingFail != 0)
                {
                    if (remainingFail > 0)
                    {
                        _failCounts.AddOrUpdate(path, 0, delegate(string k, int prev) { return prev > 0 ? prev - 1 : prev; });
                    }
                    ctx.Response.StatusCode = 503;
                    byte[] errBody = Encoding.UTF8.GetBytes("Simulated transient error");
                    ctx.Response.ContentLength64 = errBody.Length;
                    ctx.Response.OutputStream.Write(errBody, 0, errBody.Length);
                    ctx.Response.OutputStream.Close();
                    return;
                }

                byte[] payload;
                if (!_routes.TryGetValue(path, out payload))
                {
                    ctx.Response.StatusCode = 404;
                    byte[] notFound = Encoding.UTF8.GetBytes("Not found: " + path);
                    ctx.Response.ContentLength64 = notFound.Length;
                    ctx.Response.OutputStream.Write(notFound, 0, notFound.Length);
                    ctx.Response.OutputStream.Close();
                    return;
                }

                ctx.Response.StatusCode = 200;
                ctx.Response.ContentType = "application/octet-stream";
                ctx.Response.ContentLength64 = payload.Length;
                ctx.Response.OutputStream.Write(payload, 0, payload.Length);
                ctx.Response.OutputStream.Close();
            }
            catch
            {
                try { ctx.Response.Abort(); } catch { }
            }
            finally
            {
                Interlocked.Decrement(ref _activeRequests);
            }
        }

        private void UpdatePeak(int candidate)
        {
            while (true)
            {
                int observed = Volatile.Read(ref _peakConcurrency);
                if (candidate <= observed) return;
                if (Interlocked.CompareExchange(ref _peakConcurrency, candidate, observed) == observed) return;
            }
        }

        public void Dispose()
        {
            _running = false;
            try { _listener.Stop(); } catch { }
            try { _listener.Close(); } catch { }
        }
    }
}
'@
}

function Get-FreeTcpPort {
    $tcp = New-Object System.Net.Sockets.TcpListener([System.Net.IPAddress]::Loopback, 0)
    $tcp.Start()
    try {
        return $tcp.LocalEndpoint.Port
    } finally {
        $tcp.Stop()
    }
}

function New-SyntheticHdf5Bytes {
    param(
        [string]$Tag,
        [int]$Size = 2048
    )
    $buf = New-Object byte[] $Size
    $magic = [byte[]](0x89, 0x48, 0x44, 0x46, 0x0D, 0x0A, 0x1A, 0x0A)
    [Array]::Copy($magic, 0, $buf, 0, $magic.Length)
    $tagBytes = [System.Text.Encoding]::ASCII.GetBytes($Tag)
    [Array]::Copy($tagBytes, 0, $buf, 16, [Math]::Min($tagBytes.Length, $Size - 16))
    return $buf
}

function New-SyntheticZipBytes {
    param(
        [string]$EntryName,
        [byte[]]$EntryBytes
    )
    $ms = New-Object System.IO.MemoryStream
    $archive = New-Object System.IO.Compression.ZipArchive($ms, [System.IO.Compression.ZipArchiveMode]::Create, $true)
    try {
        $entry = $archive.CreateEntry($EntryName)
        $es = $entry.Open()
        try {
            $es.Write($EntryBytes, 0, $EntryBytes.Length)
        } finally {
            $es.Dispose()
        }
    } finally {
        $archive.Dispose()
    }
    $bytes = $ms.ToArray()
    $ms.Dispose()
    return $bytes
}

function Assert-True {
    param(
        [bool]$Condition,
        [string]$Message
    )
    if (-not $Condition) {
        throw "ASSERTION FAILED: $Message"
    }
}

function Get-PowerShellExe {
    $procPath = (Get-Process -Id $PID).Path
    if ($procPath -and (Test-Path -LiteralPath $procPath)) {
        return $procPath
    }
    return 'powershell.exe'
}

function Start-DownloaderProcess {
    param(
        [string]$PackId,
        [string]$Destination,
        [string]$StatusFile,
        [string]$CancelFile,
        [string]$BaseUrl,
        [string]$MetricsFile,
        [string]$AllowedRoot = '',
        [int]$MaxConcurrency = 6,
        [int]$RetryBaseDelayMs = 40,
        [string]$ScriptPath = $downloaderScript
    )
    $pwshExe = Get-PowerShellExe
    $isWin = ($PSVersionTable.PSEdition -eq 'Desktop' -or $IsWindows)
    $argList = New-Object System.Collections.Generic.List[string]
    $argList.Add('-NoProfile')
    if ($isWin) {
        $argList.Add('-ExecutionPolicy')
        $argList.Add('Bypass')
    }
    $argList.Add('-File')
    $argList.Add($ScriptPath)
    $argList.Add('-PackId')
    $argList.Add($PackId)
    $argList.Add('-Destination')
    $argList.Add($Destination)
    $argList.Add('-StatusFile')
    $argList.Add($StatusFile)
    if ($CancelFile -ne '') {
        $argList.Add('-CancelFile')
        $argList.Add($CancelFile)
    }
    if ($AllowedRoot -ne '') {
        $argList.Add('-AllowedRoot')
        $argList.Add($AllowedRoot)
    }
    $argList.Add('-MaxConcurrency')
    $argList.Add([string]$MaxConcurrency)
    $argList.Add('-BaseUrl')
    $argList.Add($BaseUrl)
    $argList.Add('-RetryBaseDelayMs')
    $argList.Add([string]$RetryBaseDelayMs)
    $argList.Add('-MetricsFile')
    $argList.Add($MetricsFile)

    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $pwshExe
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $escaped = @()
    foreach ($a in $argList) {
        if ($a -eq '' -or $a -match '[\s"]') {
            $escaped += '"' + ($a -replace '"', '\"') + '"'
        } else {
            $escaped += $a
        }
    }
    $psi.Arguments = ($escaped -join ' ')

    $proc = New-Object System.Diagnostics.Process
    $proc.StartInfo = $psi
    [void]$proc.Start()
    return $proc
}

function Invoke-DownloaderSync {
    param(
        [string]$PackId,
        [string]$Destination,
        [string]$StatusFile,
        [string]$CancelFile,
        [string]$BaseUrl,
        [string]$MetricsFile,
        [string]$AllowedRoot = '',
        [int]$MaxConcurrency = 6,
        [int]$RetryBaseDelayMs = 40,
        [string]$ScriptPath = $downloaderScript
    )
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $proc = Start-DownloaderProcess -PackId $PackId -Destination $Destination -StatusFile $StatusFile -CancelFile $CancelFile -BaseUrl $BaseUrl -MetricsFile $MetricsFile -AllowedRoot $AllowedRoot -MaxConcurrency $MaxConcurrency -RetryBaseDelayMs $RetryBaseDelayMs -ScriptPath $ScriptPath
    $stdoutTask = $proc.StandardOutput.ReadToEndAsync()
    $stderrTask = $proc.StandardError.ReadToEndAsync()
    $proc.WaitForExit()
    $sw.Stop()
    $exitCode = $proc.ExitCode
    $stdout = $stdoutTask.Result
    $stderr = $stderrTask.Result
    $proc.Dispose()
    return [pscustomobject]@{
        ExitCode  = $exitCode
        ElapsedMs = [long]$sw.ElapsedMilliseconds
        Stdout    = $stdout
        Stderr    = $stderr
        Status    = if (Test-Path -LiteralPath $StatusFile) { Get-Content -LiteralPath $StatusFile -Raw | ConvertFrom-Json } else { $null }
        Metrics   = if (Test-Path -LiteralPath $MetricsFile) { Get-Content -LiteralPath $MetricsFile -Raw | ConvertFrom-Json } else { $null }
    }
}

$tempRoot = Join-Path ([IO.Path]::GetTempPath()) ('merula-sofa-catalog-test-' + [Guid]::NewGuid().ToString('N'))
$port = Get-FreeTcpPort
$server = $null

try {
    New-Item -ItemType Directory -Force -Path $tempRoot | Out-Null
    $server = New-Object MerulaTest.MockSofaCatalogServer($port)
    $baseUrl = $server.BaseUrl

    # Seed RIEC routes (103 subjects: 1..105 excluding 46 and 80)
    $riecIds = @(1..105 | Where-Object { $_ -ne 46 -and $_ -ne 80 })
    foreach ($idx in $riecIds) {
        $fname = 'RIEC_hrir_subject_{0:D3}.sofa' -f $idx
        $server.SetRoute("/pub/hrtf/data/$fname", (New-SyntheticHdf5Bytes -Tag $fname))
    }

    # Seed SONICOM routes (12 matching Chinese/East Asian subjects + 2 filtered out)
    $sonicomCsvLines = New-Object System.Collections.Generic.List[string]
    $sonicomCsvLines.Add('Subject,Ethnic group,HRTF,Sex at birth,Age')
    for ($i = 1; $i -le 12; $i++) {
        $sid = 'P{0:D4}' -f $i
        $eth = if (($i % 2) -eq 0) { 'Chinese' } else { 'Japanese' }
        $sonicomCsvLines.Add("$sid,$eth,TRUE,M,25")
        $fname = "${sid}_FreeFieldComp_48kHz.sofa"
        $server.SetRoute("/2022_SONICOM-HRTF-DATASET/$sid/HRTF/HRTF/48kHz/$fname", (New-SyntheticHdf5Bytes -Tag $fname))
    }
    $sonicomCsvLines.Add('P0098,South East Asian,TRUE,F,24')
    $sonicomCsvLines.Add('P0099,Chinese,FALSE,M,30')
    $server.SetRoute('/2022_SONICOM-HRTF-DATASET/metadata_and_readme/metadata.csv', [System.Text.Encoding]::UTF8.GetBytes(($sonicomCsvLines -join "`n")))

    # Seed SADIE II routes (18 ZIP archives: H3..H20)
    foreach ($n in 3..20) {
        $subj = "H$n"
        $entryName = "${subj}_48K_24bit_256tap_FIR_SOFA.sofa"
        $zipBytes = New-SyntheticZipBytes -EntryName $entryName -EntryBytes (New-SyntheticHdf5Bytes -Tag $entryName)
        $server.SetRoute("/records/12092466/files/${subj}_HRIR_SOFA.zip", $zipBytes)
    }

    # 1. RIEC benchmark: -MaxConcurrency 1 (baseline) vs -MaxConcurrency 6 (default) + status write throttling
    $server.DelayMs = 25
    $server.ResetStats()
    $riecSeqDir = Join-Path $tempRoot 'riec-seq'
    $riecSeqStatus = Join-Path $tempRoot 'riec-seq.status.json'
    $riecSeqMetrics = Join-Path $tempRoot 'riec-seq.metrics.json'
    $seqResult = Invoke-DownloaderSync -PackId 'riec-east-asian-human-48k' -Destination $riecSeqDir -StatusFile $riecSeqStatus -CancelFile '' -BaseUrl $baseUrl -MetricsFile $riecSeqMetrics -MaxConcurrency 1
    $seqPeak = $server.PeakConcurrency

    Assert-True ($seqResult.ExitCode -eq 0) "RIEC sequential baseline exited with $($seqResult.ExitCode): $($seqResult.Stderr)"
    Assert-True ($seqPeak -eq 1) "RIEC sequential baseline should have peak concurrency 1, got $seqPeak"
    $seqFiles = @(Get-ChildItem -LiteralPath $riecSeqDir -Filter '*.sofa')
    Assert-True ($seqFiles.Count -eq 103) "RIEC sequential baseline expected 103 SOFA files, got $($seqFiles.Count)"
    Assert-True ($seqResult.Status.status -eq 'downloaded') "RIEC sequential status expected 'downloaded', got '$($seqResult.Status.status)'"
    Assert-True ($seqResult.Status.completed -eq 103 -and $seqResult.Status.total -eq 103) "RIEC sequential counts expected 103/103, got $($seqResult.Status.completed)/$($seqResult.Status.total)"

    $server.ResetStats()
    $riecParDir = Join-Path $tempRoot 'riec-par'
    $riecParStatus = Join-Path $tempRoot 'riec-par.status.json'
    $riecParMetrics = Join-Path $tempRoot 'riec-par.metrics.json'
    $parResult = Invoke-DownloaderSync -PackId 'riec-east-asian-human-48k' -Destination $riecParDir -StatusFile $riecParStatus -CancelFile '' -BaseUrl $baseUrl -MetricsFile $riecParMetrics -MaxConcurrency 6
    $parPeak = $server.PeakConcurrency

    Assert-True ($parResult.ExitCode -eq 0) "RIEC parallel run exited with $($parResult.ExitCode): $($parResult.Stderr)"
    Assert-True ($parPeak -ge 3) "RIEC parallel run should achieve peak concurrency >= 3, got $parPeak"
    $parFiles = @(Get-ChildItem -LiteralPath $riecParDir -Filter '*.sofa')
    Assert-True ($parFiles.Count -eq 103) "RIEC parallel run expected 103 SOFA files, got $($parFiles.Count)"
    Assert-True ($parResult.Status.status -eq 'downloaded') "RIEC parallel status expected 'downloaded', got '$($parResult.Status.status)'"
    Assert-True ($parResult.Status.completed -eq 103 -and $parResult.Status.total -eq 103) "RIEC parallel counts expected 103/103"

    $speedup = if ($parResult.ElapsedMs -gt 0) { [Math]::Round($seqResult.ElapsedMs / [double]$parResult.ElapsedMs, 2) } else { 0.0 }
    $seqFlushCap = [Math]::Max(4, [int][Math]::Ceiling($seqResult.ElapsedMs / 500.0) + 3)
    $parFlushCap = [Math]::Max(4, [int][Math]::Ceiling($parResult.ElapsedMs / 500.0) + 3)
    Write-Output ("RIEC benchmark: seq={0}ms (peak={1}, statusWrites={2}/{3}) vs par6={4}ms (peak={5}, statusWrites={6}/{7}), speedup={8}x" -f `
        $seqResult.ElapsedMs, $seqPeak, $seqResult.Metrics.statusWriteCount, $seqFlushCap, `
        $parResult.ElapsedMs, $parPeak, $parResult.Metrics.statusWriteCount, $parFlushCap, $speedup)

    Assert-True ($parResult.ElapsedMs -lt ($seqResult.ElapsedMs * 0.55)) "Expected parallel speedup (>1.8x), got seq=$($seqResult.ElapsedMs)ms vs par6=$($parResult.ElapsedMs)ms (${speedup}x)"
    Assert-True ($seqResult.Metrics.statusWriteCount -le $seqFlushCap) "RIEC sequential status write count $($seqResult.Metrics.statusWriteCount) exceeded cap $seqFlushCap"
    Assert-True ($parResult.Metrics.statusWriteCount -le $parFlushCap) "RIEC parallel status write count $($parResult.Metrics.statusWriteCount) exceeded cap $parFlushCap"

    # 2. SONICOM parallel download and CSV filtering
    $server.DelayMs = 30
    $server.ResetStats()
    $sonicomDir = Join-Path $tempRoot 'sonicom'
    $sonicomStatus = Join-Path $tempRoot 'sonicom.status.json'
    $sonicomMetrics = Join-Path $tempRoot 'sonicom.metrics.json'
    $sonicomRes = Invoke-DownloaderSync -PackId 'sonicom-chinese-east-asian-48k' -Destination $sonicomDir -StatusFile $sonicomStatus -CancelFile '' -BaseUrl $baseUrl -MetricsFile $sonicomMetrics -MaxConcurrency 6
    Assert-True ($sonicomRes.ExitCode -eq 0) "SONICOM parallel run exited with $($sonicomRes.ExitCode): $($sonicomRes.Stderr)"
    Assert-True ($server.PeakConcurrency -ge 2) "SONICOM parallel run expected peak concurrency >= 2, got $($server.PeakConcurrency)"
    $sonicomFiles = @(Get-ChildItem -LiteralPath $sonicomDir -Filter '*.sofa')
    Assert-True ($sonicomFiles.Count -eq 12) "SONICOM expected 12 filtered SOFA files, got $($sonicomFiles.Count)"
    Assert-True (Test-Path -LiteralPath (Join-Path $sonicomDir 'east-asian-subjects.csv')) 'SONICOM should export east-asian-subjects.csv'
    Assert-True ($sonicomRes.Status.packId -eq 'sonicom-chinese-east-asian-48k') "Unexpected SONICOM packId: $($sonicomRes.Status.packId)"

    # 3. SADIE II parallel ZIP download & extraction
    $server.DelayMs = 35
    $server.ResetStats()
    $sadieDir = Join-Path $tempRoot 'sadie2'
    $sadieStatus = Join-Path $tempRoot 'sadie2.status.json'
    $sadieMetrics = Join-Path $tempRoot 'sadie2.metrics.json'
    $sadieRes = Invoke-DownloaderSync -PackId 'sadie2-v2-2-human-48k' -Destination $sadieDir -StatusFile $sadieStatus -CancelFile '' -BaseUrl $baseUrl -MetricsFile $sadieMetrics -MaxConcurrency 6
    Assert-True ($sadieRes.ExitCode -eq 0) "SADIE II parallel run exited with $($sadieRes.ExitCode): $($sadieRes.Stderr)"
    Assert-True ($server.PeakConcurrency -ge 2) "SADIE II parallel run expected peak concurrency >= 2, got $($server.PeakConcurrency)"
    $sadieFiles = @(Get-ChildItem -LiteralPath $sadieDir -Filter '*.sofa')
    Assert-True ($sadieFiles.Count -eq 18) "SADIE II expected 18 extracted SOFA files, got $($sadieFiles.Count)"
    $sadieLeftoverZips = @(Get-ChildItem -LiteralPath $sadieDir -Filter '_H*_HRIR_SOFA.zip')
    $sadieLeftoverParts = @(Get-ChildItem -LiteralPath $sadieDir -Filter '*.part')
    Assert-True ($sadieLeftoverZips.Count -eq 0 -and $sadieLeftoverParts.Count -eq 0) 'SADIE II should clean up all ZIP and .part artifacts'

    # 4. Retry handling: transient 503 succeeds on attempt 3
    $server.DelayMs = 15
    $server.ClearFailures()
    $server.ResetStats()
    $retryPath = '/records/12092466/files/H5_HRIR_SOFA.zip'
    $server.SetFailCount($retryPath, 2)
    $retryDir = Join-Path $tempRoot 'sadie2-retry'
    $retryStatus = Join-Path $tempRoot 'sadie2-retry.status.json'
    $retryMetrics = Join-Path $tempRoot 'sadie2-retry.metrics.json'
    $retryRes = Invoke-DownloaderSync -PackId 'sadie2-v2-2-human-48k' -Destination $retryDir -StatusFile $retryStatus -CancelFile '' -BaseUrl $baseUrl -MetricsFile $retryMetrics -MaxConcurrency 6 -RetryBaseDelayMs 40
    Assert-True ($retryRes.ExitCode -eq 0) "SADIE II transient retry run should succeed, got exit $($retryRes.ExitCode): $($retryRes.Stderr)"
    Assert-True ($server.GetRequestCount($retryPath) -eq 3) "Expected 3 attempts for transient failure path, got $($server.GetRequestCount($retryPath))"
    Assert-True (@(Get-ChildItem -LiteralPath $retryDir -Filter '*.sofa').Count -eq 18) 'SADIE II transient retry should extract all 18 SOFA files'

    # 5. Permanent failure after 3 retries exits with code 1 and cleans up artifacts
    $server.DelayMs = 20
    $server.ClearFailures()
    $server.ResetStats()
    $permFailPath = '/records/12092466/files/H7_HRIR_SOFA.zip'
    $server.SetFailCount($permFailPath, -1)
    $failDir = Join-Path $tempRoot 'sadie2-fail'
    $failStatus = Join-Path $tempRoot 'sadie2-fail.status.json'
    $failMetrics = Join-Path $tempRoot 'sadie2-fail.metrics.json'
    $failRes = Invoke-DownloaderSync -PackId 'sadie2-v2-2-human-48k' -Destination $failDir -StatusFile $failStatus -CancelFile '' -BaseUrl $baseUrl -MetricsFile $failMetrics -MaxConcurrency 6 -RetryBaseDelayMs 30
    Assert-True ($failRes.ExitCode -eq 1) "Permanent failure should exit with code 1, got $($failRes.ExitCode)"
    Assert-True ($failRes.Status.status -eq 'failed') "Permanent failure status should be 'failed', got '$($failRes.Status.status)'"
    Assert-True (-not [string]::IsNullOrWhiteSpace([string]$failRes.Status.error)) 'Permanent failure status should include an error message'
    Assert-True (@(Get-ChildItem -LiteralPath $failDir -Filter '*.part').Count -eq 0) 'Permanent failure should delete all .part files'
    Assert-True (@(Get-ChildItem -LiteralPath $failDir -Filter '_H*_HRIR_SOFA.zip').Count -eq 0) 'Permanent failure should delete all _H*_HRIR_SOFA.zip files'

    # 6. Cancellation exits with code 2, stops workers promptly, and cleans up artifacts
    $server.DelayMs = 150
    $server.ClearFailures()
    $server.ResetStats()
    $cancelDir = Join-Path $tempRoot 'sadie2-cancel'
    $cancelStatus = Join-Path $tempRoot 'sadie2-cancel.status.json'
    $cancelMetrics = Join-Path $tempRoot 'sadie2-cancel.metrics.json'
    $cancelFile = Join-Path $tempRoot 'cancel.flag'

    $cancelWatch = [System.Diagnostics.Stopwatch]::StartNew()
    $cancelProc = Start-DownloaderProcess -PackId 'sadie2-v2-2-human-48k' -Destination $cancelDir -StatusFile $cancelStatus -CancelFile $cancelFile -BaseUrl $baseUrl -MetricsFile $cancelMetrics -MaxConcurrency 6 -RetryBaseDelayMs 40
    $cancelStdout = $cancelProc.StandardOutput.ReadToEndAsync()
    $cancelStderr = $cancelProc.StandardError.ReadToEndAsync()
    Start-Sleep -Milliseconds 180
    [System.IO.File]::WriteAllText($cancelFile, 'cancel', [System.Text.UTF8Encoding]::new($false))
    $exited = $cancelProc.WaitForExit(10000)
    $cancelWatch.Stop()
    if (-not $exited) {
        try { $cancelProc.Kill() } catch {}
        throw 'Downloader did not exit promptly after CancelFile was created'
    }
    $cancelExitCode = $cancelProc.ExitCode
    $null = $cancelStdout.Result
    $null = $cancelStderr.Result
    $cancelProc.Dispose()

    $cancelStatusJson = Get-Content -LiteralPath $cancelStatus -Raw | ConvertFrom-Json
    Assert-True ($cancelExitCode -eq 2) "Cancellation should exit with code 2, got $cancelExitCode"
    Assert-True ($cancelStatusJson.status -eq 'cancelled') "Cancellation status should be 'cancelled', got '$($cancelStatusJson.status)'"
    Assert-True (@(Get-ChildItem -LiteralPath $cancelDir -Filter '*.part').Count -eq 0) 'Cancellation should delete all .part files'
    Assert-True (@(Get-ChildItem -LiteralPath $cancelDir -Filter '_H*_HRIR_SOFA.zip').Count -eq 0) 'Cancellation should delete all _H*_HRIR_SOFA.zip files'
    Write-Output ("Cancellation test passed in {0}ms (exitCode={1}, status={2})" -f $cancelWatch.ElapsedMilliseconds, $cancelExitCode, $cancelStatusJson.status)

    # 7. Confinement regression tests: skip-existing and count branches must reject symlinks/reparse points and hard links
    $server.DelayMs = 0
    $server.ClearFailures()
    $confinedHome = Join-Path $tempRoot 'confined-home'
    $confinedStatusDir = Join-Path $confinedHome 'status'
    $outsideDir = Join-Path $tempRoot 'outside-home'
    New-Item -ItemType Directory -Force -Path $confinedHome | Out-Null
    New-Item -ItemType Directory -Force -Path $confinedStatusDir | Out-Null
    New-Item -ItemType Directory -Force -Path $outsideDir | Out-Null
    $outsideSofa = Join-Path $outsideDir 'outside_secret.sofa'
    [System.IO.File]::WriteAllBytes($outsideSofa, (New-SyntheticHdf5Bytes -Tag 'OUTSIDE_SECRET'))

    $newReparseEscape = {
        param([string]$LinkPath, [string]$TargetFile, [string]$TargetDir)
        try {
            $null = New-Item -ItemType SymbolicLink -Path $LinkPath -Value $TargetFile -Force -ErrorAction Stop
            return 'file-symlink'
        } catch {
            $null = New-Item -ItemType Junction -Path $LinkPath -Value $TargetDir -Force -ErrorAction Stop
            return 'dir-junction'
        }
    }
    $removeTestLink = {
        param([string]$LinkPath, [string]$Kind)
        try {
            if ($Kind -eq 'dir-junction') {
                [System.IO.Directory]::Delete($LinkPath, $false)
            } else {
                [System.IO.File]::Delete($LinkPath)
            }
        } catch {}
    }

    # 7a. Invoke-DownloadFile skip-existing (RIEC) rejects hard link and reparse point
    $riecEscDir = Join-Path $confinedHome 'riec-escape'
    New-Item -ItemType Directory -Force -Path $riecEscDir | Out-Null
    $riecEscTarget = Join-Path $riecEscDir 'RIEC_hrir_subject_001.sofa'
    $riecEscStatus = Join-Path $confinedStatusDir 'riec-escape.status.json'
    $riecEscMetrics = Join-Path $confinedStatusDir 'riec-escape.metrics.json'

    $null = New-Item -ItemType HardLink -Path $riecEscTarget -Value $outsideSofa -Force
    try {
        $server.ResetStats()
        $riecHlRes = Invoke-DownloaderSync -PackId 'riec-east-asian-human-48k' -Destination $riecEscDir -StatusFile $riecEscStatus -CancelFile '' -BaseUrl $baseUrl -MetricsFile $riecEscMetrics -AllowedRoot $confinedHome -MaxConcurrency 1 -RetryBaseDelayMs 10
        Assert-True ($riecHlRes.ExitCode -eq 1) "RIEC hard-link skip-existing should fail with exit 1, got $($riecHlRes.ExitCode)"
        Assert-True ($riecHlRes.Status.status -eq 'failed') "RIEC hard-link status should be 'failed', got '$($riecHlRes.Status.status)'"
        Assert-True ([string]$riecHlRes.Status.error -match 'Hard-linked file rejected') "RIEC hard-link error should mention hard-link rejection, got '$($riecHlRes.Status.error)'"
        Assert-True ($server.TotalRequests -eq 0) "RIEC hard-link rejection should abort before downloading, got $($server.TotalRequests) requests"
    } finally {
        & $removeTestLink $riecEscTarget 'hard-link'
    }

    $riecReparseKind = & $newReparseEscape $riecEscTarget $outsideSofa $outsideDir
    try {
        $server.ResetStats()
        $riecSymRes = Invoke-DownloaderSync -PackId 'riec-east-asian-human-48k' -Destination $riecEscDir -StatusFile $riecEscStatus -CancelFile '' -BaseUrl $baseUrl -MetricsFile $riecEscMetrics -AllowedRoot $confinedHome -MaxConcurrency 1 -RetryBaseDelayMs 10
        Assert-True ($riecSymRes.ExitCode -eq 1) "RIEC $riecReparseKind skip-existing should fail with exit 1, got $($riecSymRes.ExitCode)"
        Assert-True ($riecSymRes.Status.status -eq 'failed') "RIEC $riecReparseKind status should be 'failed', got '$($riecSymRes.Status.status)'"
        Assert-True ([string]$riecSymRes.Status.error -match 'Reparse point') "RIEC $riecReparseKind error should mention reparse point rejection, got '$($riecSymRes.Status.error)'"
        Assert-True ($server.TotalRequests -eq 0) "RIEC $riecReparseKind rejection should abort before downloading, got $($server.TotalRequests) requests"
    } finally {
        & $removeTestLink $riecEscTarget $riecReparseKind
    }

    # 7b. SADIE II existing-subject skip branch rejects hard link and reparse point without early-skipping
    $sadieEscDir = Join-Path $confinedHome 'sadie-escape'
    New-Item -ItemType Directory -Force -Path $sadieEscDir | Out-Null
    $sadieEscTarget = Join-Path $sadieEscDir 'H3_48K_24bit_256tap_FIR_SOFA.sofa'
    $sadieEscStatus = Join-Path $confinedStatusDir 'sadie-escape.status.json'
    $sadieEscMetrics = Join-Path $confinedStatusDir 'sadie-escape.metrics.json'

    $null = New-Item -ItemType HardLink -Path $sadieEscTarget -Value $outsideSofa -Force
    try {
        $server.ResetStats()
        $sadieHlRes = Invoke-DownloaderSync -PackId 'sadie2-v2-2-human-48k' -Destination $sadieEscDir -StatusFile $sadieEscStatus -CancelFile '' -BaseUrl $baseUrl -MetricsFile $sadieEscMetrics -AllowedRoot $confinedHome -MaxConcurrency 2 -RetryBaseDelayMs 10
        Assert-True ($sadieHlRes.ExitCode -eq 1) "SADIE II hard-link skip-existing should fail with exit 1, got $($sadieHlRes.ExitCode)"
        Assert-True ($sadieHlRes.Status.status -eq 'failed') "SADIE II hard-link status should be 'failed', got '$($sadieHlRes.Status.status)'"
        Assert-True ([string]$sadieHlRes.Status.error -match 'Hard-linked file rejected') "SADIE II hard-link error should mention hard-link rejection, got '$($sadieHlRes.Status.error)'"
        Assert-True ($server.TotalRequests -eq 0) "SADIE II hard-link rejection should abort before downloading, got $($server.TotalRequests) requests"
    } finally {
        & $removeTestLink $sadieEscTarget 'hard-link'
    }

    $sadieReparseKind = & $newReparseEscape $sadieEscTarget $outsideSofa $outsideDir
    try {
        $server.ResetStats()
        $sadieSymRes = Invoke-DownloaderSync -PackId 'sadie2-v2-2-human-48k' -Destination $sadieEscDir -StatusFile $sadieEscStatus -CancelFile '' -BaseUrl $baseUrl -MetricsFile $sadieEscMetrics -AllowedRoot $confinedHome -MaxConcurrency 2 -RetryBaseDelayMs 10
        Assert-True ($sadieSymRes.ExitCode -eq 1) "SADIE II $sadieReparseKind skip-existing should fail with exit 1, got $($sadieSymRes.ExitCode)"
        Assert-True ($sadieSymRes.Status.status -eq 'failed') "SADIE II $sadieReparseKind status should be 'failed', got '$($sadieSymRes.Status.status)'"
        Assert-True ([string]$sadieSymRes.Status.error -match 'Reparse point') "SADIE II $sadieReparseKind error should mention reparse point rejection, got '$($sadieSymRes.Status.error)'"
        Assert-True ($server.TotalRequests -eq 0) "SADIE II $sadieReparseKind rejection should abort before downloading, got $($server.TotalRequests) requests"
    } finally {
        & $removeTestLink $sadieEscTarget $sadieReparseKind
    }

    # 7c. HUTUBS existingCount accepts 90 confined regular files and rejects hard link / reparse point
    $hutubsEscDir = Join-Path $confinedHome 'hutubs-escape'
    New-Item -ItemType Directory -Force -Path $hutubsEscDir | Out-Null
    $hutubsEscStatus = Join-Path $confinedStatusDir 'hutubs-escape.status.json'
    $hutubsEscMetrics = Join-Path $confinedStatusDir 'hutubs-escape.metrics.json'
    for ($i = 1; $i -le 90; $i++) {
        $hName = 'pp{0:D2}_HRIRs_measured.sofa' -f $i
        [System.IO.File]::WriteAllBytes((Join-Path $hutubsEscDir $hName), (New-SyntheticHdf5Bytes -Tag $hName))
    }

    $server.ResetStats()
    $hutubsOkRes = Invoke-DownloaderSync -PackId 'hutubs-measured-44k' -Destination $hutubsEscDir -StatusFile $hutubsEscStatus -CancelFile '' -BaseUrl $baseUrl -MetricsFile $hutubsEscMetrics -AllowedRoot $confinedHome -MaxConcurrency 2 -RetryBaseDelayMs 10
    Assert-True ($hutubsOkRes.ExitCode -eq 0) "HUTUBS valid confined existingCount should exit 0, got $($hutubsOkRes.ExitCode): $($hutubsOkRes.Stderr)"
    Assert-True ($hutubsOkRes.Status.status -eq 'downloaded') "HUTUBS valid existingCount status should be 'downloaded', got '$($hutubsOkRes.Status.status)'"
    Assert-True ($hutubsOkRes.Status.completed -eq 90) "HUTUBS valid existingCount expected 90 completed, got $($hutubsOkRes.Status.completed)"
    Assert-True ($server.TotalRequests -eq 0) "HUTUBS valid existingCount should not hit server, got $($server.TotalRequests) requests"

    $hutubsLastTarget = Join-Path $hutubsEscDir 'pp90_HRIRs_measured.sofa'
    [System.IO.File]::Delete($hutubsLastTarget)
    $null = New-Item -ItemType HardLink -Path $hutubsLastTarget -Value $outsideSofa -Force
    try {
        $server.ResetStats()
        $hutubsHlRes = Invoke-DownloaderSync -PackId 'hutubs-measured-44k' -Destination $hutubsEscDir -StatusFile $hutubsEscStatus -CancelFile '' -BaseUrl $baseUrl -MetricsFile $hutubsEscMetrics -AllowedRoot $confinedHome -MaxConcurrency 2 -RetryBaseDelayMs 10
        Assert-True ($hutubsHlRes.ExitCode -eq 1) "HUTUBS hard-link existingCount should fail with exit 1, got $($hutubsHlRes.ExitCode)"
        Assert-True ($hutubsHlRes.Status.status -eq 'failed') "HUTUBS hard-link status should be 'failed', got '$($hutubsHlRes.Status.status)'"
        Assert-True ([string]$hutubsHlRes.Status.error -match 'Hard-linked file rejected') "HUTUBS hard-link error should mention hard-link rejection, got '$($hutubsHlRes.Status.error)'"
        Assert-True ($server.TotalRequests -eq 0) "HUTUBS hard-link rejection should abort before downloading, got $($server.TotalRequests) requests"
    } finally {
        & $removeTestLink $hutubsLastTarget 'hard-link'
    }

    $hutubsReparseKind = & $newReparseEscape $hutubsLastTarget $outsideSofa $outsideDir
    try {
        $server.ResetStats()
        $hutubsSymRes = Invoke-DownloaderSync -PackId 'hutubs-measured-44k' -Destination $hutubsEscDir -StatusFile $hutubsEscStatus -CancelFile '' -BaseUrl $baseUrl -MetricsFile $hutubsEscMetrics -AllowedRoot $confinedHome -MaxConcurrency 2 -RetryBaseDelayMs 10
        Assert-True ($hutubsSymRes.ExitCode -eq 1) "HUTUBS $hutubsReparseKind existingCount should fail with exit 1, got $($hutubsSymRes.ExitCode)"
        Assert-True ($hutubsSymRes.Status.status -eq 'failed') "HUTUBS $hutubsReparseKind status should be 'failed', got '$($hutubsSymRes.Status.status)'"
        Assert-True ([string]$hutubsSymRes.Status.error -match 'Reparse point') "HUTUBS $hutubsReparseKind error should mention reparse point rejection, got '$($hutubsSymRes.Status.error)'"
        Assert-True ($server.TotalRequests -eq 0) "HUTUBS $hutubsReparseKind rejection should abort before downloading, got $($server.TotalRequests) requests"
    } finally {
        & $removeTestLink $hutubsLastTarget $hutubsReparseKind
    }

    Write-Output 'Confinement skip-existing/count regression tests passed (RIEC, SADIE II, HUTUBS).'

    # 8. Standalone staged product-directory copy resolves sibling Merula-PathGuard.ps1 without parent repo tree
    [System.IO.File]::WriteAllBytes($hutubsLastTarget, (New-SyntheticHdf5Bytes -Tag 'pp90_HRIRs_measured.sofa'))
    $stagedProductDir = Join-Path $tempRoot 'standalone-product'
    New-Item -ItemType Directory -Force -Path $stagedProductDir | Out-Null
    $stagedDownloader = Join-Path $stagedProductDir 'Download-SofaCatalog.ps1'
    $stagedPathGuard = Join-Path $stagedProductDir 'Merula-PathGuard.ps1'
    Copy-Item -LiteralPath $downloaderScript -Destination $stagedDownloader -Force
    Copy-Item -LiteralPath (Join-Path $repoRoot 'tools/Merula-PathGuard.ps1') -Destination $stagedPathGuard -Force

    $stagedStatus = Join-Path $confinedStatusDir 'staged-product.status.json'
    $stagedMetrics = Join-Path $confinedStatusDir 'staged-product.metrics.json'
    $server.ResetStats()
    $stagedRes = Invoke-DownloaderSync -PackId 'hutubs-measured-44k' -Destination $hutubsEscDir -StatusFile $stagedStatus -CancelFile '' -BaseUrl $baseUrl -MetricsFile $stagedMetrics -AllowedRoot $confinedHome -MaxConcurrency 2 -RetryBaseDelayMs 10 -ScriptPath $stagedDownloader
    Assert-True ($stagedRes.ExitCode -eq 0) "Standalone staged product-dir invocation should exit 0, got $($stagedRes.ExitCode): $($stagedRes.Stderr)"
    Assert-True ($stagedRes.Status.status -eq 'downloaded') "Standalone staged product-dir status should be 'downloaded', got '$($stagedRes.Status.status)'"
    Write-Output 'Standalone staged product-directory layout regression test passed.'

    Write-Output 'Download-SofaCatalog.ps1 benchmark and regression tests passed.'
} finally {
    if ($server) {
        $server.Dispose()
    }
    if (Test-Path -LiteralPath $tempRoot) {
        Remove-Item -LiteralPath $tempRoot -Recurse -Force -ErrorAction SilentlyContinue
    }
}
