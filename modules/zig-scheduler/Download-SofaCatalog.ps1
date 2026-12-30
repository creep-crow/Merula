# Modified by the Merula project, 2026-12-31. See MODIFICATIONS.md.
param(
    [Parameter(Mandatory = $true)]
    [ValidateSet('sonicom-chinese-east-asian-48k', 'sadie2-v2-2-human-48k', 'riec-east-asian-human-48k', 'hutubs-measured-44k')]
    [string]$PackId,
    [Parameter(Mandatory = $true)]
    [string]$Destination,
    [Parameter(Mandatory = $true)]
    [string]$StatusFile,
    [string]$CancelFile = ''
)

$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
Add-Type -AssemblyName System.IO.Compression.FileSystem

$Hdf5Magic = [byte[]](0x89, 0x48, 0x44, 0x46, 0x0D, 0x0A, 0x1A, 0x0A)
$UserAgent = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) MerulaSofaCatalog/1.0'

function Test-Cancelled {
    return ($CancelFile -ne '' -and (Test-Path -LiteralPath $CancelFile))
}

function Write-StatusJson {
    param(
        [string]$Status,
        [int]$Completed,
        [int]$Total,
        [string]$CurrentFile,
        [long]$DownloadedBytes,
        [string]$ErrorMessage = ''
    )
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
        [bool]$VerifyHdf5 = $true
    )
    if ($VerifyHdf5 -and (Test-Hdf5File -Path $TargetPath)) {
        return (Get-Item -LiteralPath $TargetPath).Length
    }
    $partPath = "$TargetPath.part"
    if (Test-Path -LiteralPath $partPath) { Remove-Item -LiteralPath $partPath -Force }
    $lastError = $null
    for ($attempt = 1; $attempt -le 3; $attempt++) {
        if (Test-Cancelled) { throw 'CANCELLED' }
        try {
            $req = [System.Net.HttpWebRequest]::Create($Url)
            $req.UserAgent = $UserAgent
            $req.Timeout = 60000
            $req.ReadWriteTimeout = 60000
            $req.AllowAutoRedirect = $true
            $resp = $req.GetResponse()
            try {
                $inStream = $resp.GetResponseStream()
                $outStream = [System.IO.File]::Create($partPath)
                try {
                    $buffer = New-Object byte[] 131072
                    $totalRead = [long]0
                    while (($n = $inStream.Read($buffer, 0, $buffer.Length)) -gt 0) {
                        if (Test-Cancelled) { throw 'CANCELLED' }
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
            if ($VerifyHdf5 -and -not (Test-Hdf5File -Path $partPath)) {
                throw "Downloaded file failed HDF5 header verification: $TargetPath"
            }
            Move-Item -LiteralPath $partPath -Destination $TargetPath -Force
            return (Get-Item -LiteralPath $TargetPath).Length
        } catch {
            if (Test-Path -LiteralPath $partPath) { Remove-Item -LiteralPath $partPath -Force }
            if ($_.Exception.Message -eq 'CANCELLED') { throw 'CANCELLED' }
            $lastError = $_.Exception.Message
            if ($attempt -lt 3) { Start-Sleep -Seconds ($attempt * 2) }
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

try {
    New-Item -ItemType Directory -Force -Path $Destination | Out-Null
    $downloadedBytes = [long]0
    Write-StatusJson -Status 'downloading' -Completed 0 -Total 0 -CurrentFile 'Preparing catalog...' -DownloadedBytes 0

    if ($PackId -eq 'sonicom-chinese-east-asian-48k') {
        $metaUrl = 'https://transfer.ic.ac.uk:9090/2022_SONICOM-HRTF-DATASET/metadata_and_readme/metadata.csv'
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
        $total = $subjects.Count
        $done = 0
        foreach ($item in $subjects) {
            if (Test-Cancelled) { throw 'CANCELLED' }
            $fname = $item.File
            Write-StatusJson -Status 'downloading' -Completed $done -Total $total -CurrentFile $fname -DownloadedBytes $downloadedBytes
            $url = "https://transfer.ic.ac.uk:9090/2022_SONICOM-HRTF-DATASET/$($item.Subject)/HRTF/HRTF/48kHz/$fname"
            $bytes = Invoke-DownloadFile -Url $url -TargetPath (Join-Path $Destination $fname) -VerifyHdf5 $true
            $downloadedBytes += $bytes
            $done++
            Write-StatusJson -Status 'downloading' -Completed $done -Total $total -CurrentFile $fname -DownloadedBytes $downloadedBytes
        }
    } elseif ($PackId -eq 'sadie2-v2-2-human-48k') {
        $subjects = 3..20 | ForEach-Object { "H$_" }
        $total = $subjects.Count
        $done = 0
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
            $zipPath = Join-Path $Destination $zipName
            Write-StatusJson -Status 'downloading' -Completed $done -Total $total -CurrentFile $zipName -DownloadedBytes $downloadedBytes
            $url = "https://zenodo.org/records/12092466/files/${subj}_HRIR_SOFA.zip?download=1"
            [void](Invoke-DownloadFile -Url $url -TargetPath $zipPath -VerifyHdf5 $false)
            try {
                $zip = [System.IO.Compression.ZipFile]::OpenRead($zipPath)
                try {
                    $entries = $zip.Entries | Where-Object { $_.Name.ToLowerInvariant().EndsWith('.sofa') -and $_.Name.ToLowerInvariant().Contains('48k') }
                    if (-not $entries) {
                        $entries = $zip.Entries | Where-Object { $_.Name.ToLowerInvariant().EndsWith('.sofa') }
                    }
                    $extracted = 0
                    foreach ($entry in $entries) {
                        $ms = New-Object System.IO.MemoryStream
                        $es = $entry.Open()
                        try { $es.CopyTo($ms) } finally { $es.Dispose() }
                        $raw = $ms.ToArray()
                        $ms.Dispose()
                        if (-not (Test-Hdf5Bytes -Bytes $raw)) { continue }
                        $outFile = Join-Path $Destination $entry.Name
                        [System.IO.File]::WriteAllBytes($outFile, $raw)
                        $downloadedBytes += $raw.Length
                        $extracted++
                    }
                    if ($extracted -eq 0) { throw "No valid 48 kHz SOFA file found in $zipName" }
                } finally {
                    $zip.Dispose()
                }
            } finally {
                if (Test-Path -LiteralPath $zipPath) { Remove-Item -LiteralPath $zipPath -Force }
            }
            $done++
            Write-StatusJson -Status 'downloading' -Completed $done -Total $total -CurrentFile "${subj}_48K.sofa" -DownloadedBytes $downloadedBytes
        }
    } elseif ($PackId -eq 'riec-east-asian-human-48k') {
        $ids = 1..105 | Where-Object { $_ -ne 46 -and $_ -ne 80 }
        $total = $ids.Count
        $done = 0
        foreach ($idx in $ids) {
            if (Test-Cancelled) { throw 'CANCELLED' }
            $fname = 'RIEC_hrir_subject_{0:D3}.sofa' -f $idx
            Write-StatusJson -Status 'downloading' -Completed $done -Total $total -CurrentFile $fname -DownloadedBytes $downloadedBytes
            $url = "https://www.riec.tohoku.ac.jp/pub/hrtf/data/$fname"
            $bytes = Invoke-DownloadFile -Url $url -TargetPath (Join-Path $Destination $fname) -VerifyHdf5 $true
            $downloadedBytes += $bytes
            $done++
            Write-StatusJson -Status 'downloading' -Completed $done -Total $total -CurrentFile $fname -DownloadedBytes $downloadedBytes
        }
    } elseif ($PackId -eq 'hutubs-measured-44k') {
        $existingCount = @(Get-ChildItem -LiteralPath $Destination -Filter '*_HRIRs_measured.sofa' -ErrorAction SilentlyContinue).Count
        if ($existingCount -ge 90) {
            $downloadedBytes = (Get-ChildItem -LiteralPath $Destination -Filter '*_HRIRs_measured.sofa' | Measure-Object -Property Length -Sum).Sum
            Write-StatusJson -Status 'downloaded' -Completed $existingCount -Total $existingCount -CurrentFile 'HUTUBS measured HRIRs' -DownloadedBytes $downloadedBytes
            exit 0
        }
        $zipPath = Join-Path $Destination '_HUTUBS_HRIRs.zip'
        Write-StatusJson -Status 'downloading' -Completed 0 -Total 96 -CurrentFile 'HRIRs.zip' -DownloadedBytes 0
        $primaryUrl = 'https://depositonce.tu-berlin.de/bitstreams/9f8b8874-c567-43fa-9085-eac010599a66/download'
        $fallbackUrl = 'https://depositonce.tu-berlin.de/server/api/core/bitstreams/9f8b8874-c567-43fa-9085-eac010599a66/content'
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
            Write-StatusJson -Status 'extracting' -Completed 0 -Total 96 -CurrentFile 'HRIRs.zip' -DownloadedBytes 0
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
    Write-StatusJson -Status 'downloaded' -Completed $sofaFiles.Count -Total $sofaFiles.Count -CurrentFile '' -DownloadedBytes $downloadedBytes
    exit 0
} catch {
    if ($_.Exception.Message -eq 'CANCELLED') {
        Write-StatusJson -Status 'cancelled' -Completed 0 -Total 0 -CurrentFile '' -DownloadedBytes 0 -ErrorMessage ''
        exit 2
    }
    Write-StatusJson -Status 'failed' -Completed 0 -Total 0 -CurrentFile '' -DownloadedBytes 0 -ErrorMessage $_.Exception.Message
    Write-Error $_.Exception.Message
    exit 1
}
