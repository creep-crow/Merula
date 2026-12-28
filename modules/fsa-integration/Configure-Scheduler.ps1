# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
param(
 [Parameter(Mandatory=$true)][string]$Configuration,
 [ValidateSet('Zig')][string]$Scheduler='Zig',
 [string]$TelemetryPython='',
 [string]$ControlExecutable='',
 [string]$PlaybackConfig,
 [bool]$StartOnLaunch,
 [string]$FrontendFormat
)
$ErrorActionPreference='Stop'
$root=(Resolve-Path "$PSScriptRoot/../..").Path
$nativeCandidate=if($ControlExecutable){$ControlExecutable}else{Join-Path $root 'build/nsp-product/merula-scheduler.exe'}
$path=(Resolve-Path -LiteralPath $Configuration).Path
$text=[IO.File]::ReadAllText($path)
$sections=[regex]::Matches($text,'(?ms)^\[NSP\][^\r\n]*\r?\n(?<body>.*?)(?=^\[|\z)')
if($sections.Count -gt 1){throw 'Duplicate NSP sections; preserve and repair configuration explicitly'}
$body=if($sections.Count){$sections[0].Groups['body'].Value}else{''}
. (Join-Path $root 'tools/Merula-PathGuard.ps1')
function Resolve-TrustedPythonPath([string]$Candidate, [bool]$Elevated) {
 if(-not (Test-SafeDrivePath $Candidate)){
  throw "Untrusted Python path '$Candidate'. Pass -TelemetryPython pointing to a local absolute python.exe (for example C:\Program Files\Python312\python.exe) or bundled runtime."
 }
 $canonical=Resolve-CanonicalTrustedPath -Candidate $Candidate -IsDirectory $false -VerifyAcl $Elevated
 foreach($userEnv in @($env:LOCALAPPDATA, $env:APPDATA, $env:USERPROFILE)){
  if(-not [string]::IsNullOrWhiteSpace($userEnv)){
   $prefix=$userEnv.TrimEnd('\','/')+'\'
   if($canonical.StartsWith($prefix,[StringComparison]::OrdinalIgnoreCase)){
    if($Elevated){
     throw "Per-user Python installation '$canonical' is not allowed for elevated Merula sessions. Select a machine-wide Administrator-owned Python (for example C:\Program Files\Python312\python.exe) or bundled runtime."
    }
    Write-Warning "Per-user Python installation '$canonical' is permitted only for non-elevated development; elevated Merula sessions require a machine-wide Administrator-owned Python."
    break
   }
  }
 }
 return $canonical
}
function Resolve-TrustedControlExecutablePath([string]$Candidate, [bool]$Elevated, [string]$ConfigurationPath) {
 if(-not (Test-SafeDrivePath $Candidate)){
  throw "Untrusted ControlExecutable path '$Candidate'. Pass -ControlExecutable pointing to a local absolute merula-scheduler.exe."
 }
 if($Scheduler -eq 'Zig' -and -not(Test-Path -LiteralPath $Candidate -PathType Leaf)){throw 'Build the Zig scheduler first; Python fallback is disabled'}
 $canonical=Resolve-CanonicalTrustedPath -Candidate $Candidate -IsDirectory $false -VerifyAcl $false
 if($Elevated){
  try {
   return Resolve-CanonicalTrustedPath -Candidate $Candidate -IsDirectory $false -VerifyAcl $true
  } catch {
   $buildPrefix=(Join-Path $root 'build').TrimEnd('\','/')+'\'
   $defaultBuildExe=[IO.Path]::GetFullPath((Join-Path $root 'build/nsp-product/merula-scheduler.exe'))
   if($ConfigurationPath.StartsWith($buildPrefix,[StringComparison]::OrdinalIgnoreCase) -and $canonical.Equals($defaultBuildExe,[StringComparison]::OrdinalIgnoreCase)){
    Write-Warning "ControlExecutable '$canonical' is a local build-tree binary without Administrator-only ancestor ACLs; elevated Merula.exe requires installing or staging it in an Administrator-owned directory."
    return $canonical
   }
   throw
  }
 }
 return $canonical
}
$isElevated=Test-IsProcessElevated
$native=Resolve-TrustedControlExecutablePath -Candidate $nativeCandidate -Elevated $isElevated -ConfigurationPath $path
if(-not $TelemetryPython){
 $old=[regex]::Match($body,'(?mi)^Python=([^\r\n]+)')
 if($old.Success -and -not [string]::IsNullOrWhiteSpace($old.Groups[1].Value)){
  $TelemetryPython=$old.Groups[1].Value.Trim()
 }else{
  $cmd=Get-Command python.exe -ErrorAction SilentlyContinue
  $TelemetryPython=if($cmd){$cmd.Source}else{''}
 }
}
$TelemetryPython=Resolve-TrustedPythonPath -Candidate $TelemetryPython -Elevated $isElevated
# Retired Python control hosts are not a selectable runtime. Remove their
# stale key while preserving Python for endpoint preparation and telemetry.
$body=[regex]::Replace($body,'(?mi)^ControlScript=[^\r\n]*(?:\r?\n|$)','')
$values=[ordered]@{Scheduler=$Scheduler;ControlExecutable=$native;Python=$TelemetryPython;PipelineInitScript=(Join-Path $root 'modules/pipeline-init/pipeline.py')}
if($PSBoundParameters.ContainsKey('StartOnLaunch')){$values.StartOnLaunch=[int]$StartOnLaunch}
if($PSBoundParameters.ContainsKey('FrontendFormat')){
 if($FrontendFormat -notin @('WindowsSonic','DTSXForHomeTheater','DolbyAtmosForHomeTheater','DolbyAtmosForHeadphones','DolbyAtmosForSpeakers','DTSHeadphoneX','DTSXUltra')){throw 'Unknown spatial frontend'}
 $values.FrontendFormat=$FrontendFormat
}
if($PSBoundParameters.ContainsKey('PlaybackConfig')){
 if($PlaybackConfig){
  # Match nsp_playback.h before reading a profile or saving an unusable path.
  if($Scheduler -ne 'Zig' -or $PlaybackConfig.Length -ge 1023 -or $PlaybackConfig -notmatch '^[A-Za-z]:[\\/]' -or
     $PlaybackConfig.Substring(2) -match '[:\r\n"]|[\\/]\.\.?([\\/]|$)' -or
     -not(Test-Path -LiteralPath $PlaybackConfig -PathType Leaf) -or
     ([IO.File]::GetAttributes($PlaybackConfig) -band [IO.FileAttributes]::ReparsePoint)){
   throw 'PlaybackConfig requires Zig and an existing local absolute JSON path'
  }
  # Mirror desktop_playback.select without executing a configurable binary.
  # Only ROAR accepts a top-level mode. Nested binaural.mode is independent.
  $json=[IO.File]::ReadAllText($PlaybackConfig)
  if($json -notmatch '^\s*\{'){throw 'PlaybackConfig must be a JSON object'}
  $settings=ConvertFrom-Json -InputObject $json
  $renderer='roar'
  $selection=$settings.PSObject.Properties['renderer']
  if($null -ne $selection){
   $renderer=$selection.Value
   if(-not $selection.Name.Equals('renderer') -or $renderer -isnot [string] -or
      -not @('roar','olr','lira','binaural').Contains($renderer)){throw 'Unknown playback renderer'}
  }
  $mode=$settings.PSObject.Properties['mode']
  if($null -ne $mode){
   if(-not $mode.Name.Equals('mode') -or ($null -ne $mode.Value -and
      ($renderer -cin @('lira','binaural') -or $mode.Value -isnot [string] -or -not $mode.Value.Equals('olr')))){
    throw 'Invalid playback renderer mode'
   }
  }
 }
 $values.PlaybackConfig=$PlaybackConfig
}
foreach($key in $values.Keys){
 $value=[string]$values[$key]
 if($value -match '[\r\n"]'){throw 'Invalid scheduler configuration value'}
 $pattern='(?mi)^'+[regex]::Escape($key)+'=[^\r\n]*(?:\r?\n|$)'
 $line=$key+'='+$value+"`r`n"
 if([regex]::IsMatch($body,$pattern)){$body=[regex]::Replace($body,$pattern,[Text.RegularExpressions.MatchEvaluator]{param($m)$line})}
 else{$body=$body.TrimEnd("`r","`n")+"`r`n"+$line}
}
$replacement="[NSP]`r`n"+$body
if($sections.Count){$section=$sections[0];$text=$text.Substring(0,$section.Index)+$replacement+$text.Substring($section.Index+$section.Length)}
else{$text=$text.TrimEnd("`r","`n")+"`r`n`r`n"+$replacement}
[IO.File]::WriteAllText($path,$text,[Text.Encoding]::Unicode)
Write-Output "Configured Merula scheduler: $Scheduler"
