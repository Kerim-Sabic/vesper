param(
    [Parameter(Mandatory=$true)][string]$Exe,
    [string]$Output = "checks\native-$([guid]::NewGuid().ToString('N').Substring(0,8))",
    [string[]]$Scenes = @("dark", "light", "small", "small-dark", "join", "small-join", "settings", "small-settings"),
    [switch]$SkipCall
)
$ErrorActionPreference = 'Stop'
$binary = (Resolve-Path -LiteralPath $Exe).Path
$folder = (New-Item -ItemType Directory -Path $Output).FullName
Write-Output "Checking $binary in $folder"
function Start-VesperCheck([string]$Scene) {
    Start-Process -FilePath $binary -ArgumentList "--check-native $Scene" -PassThru -WorkingDirectory $folder -WindowStyle Hidden
}
function Complete-VesperCheck($Process, [string]$Scene) {
    if (!$Process.WaitForExit(53000)) {
        if (!$Process.HasExited) {$Process.Kill()}
        throw "Vesper check timed out in $Scene."
    }
    if ($Process.ExitCode -ne 0) {throw "Vesper check exited with $($Process.ExitCode) in $Scene."}
    $log=Join-Path $folder "$Scene.fail"
    if (Test-Path -LiteralPath $log) {throw (Get-Content -LiteralPath $log -Raw)}
    if (!(Test-Path -LiteralPath (Join-Path $folder "$Scene.png"))) {throw "Missing screen in $Scene."}
    Write-Output "PASS $Scene"
}
foreach ($scene in $Scenes) {
    $proc=Start-VesperCheck $scene
    Complete-VesperCheck $proc $scene
}
if (!$SkipCall) {
    $first=Start-VesperCheck "host"
    $second=Start-VesperCheck "guest"
    Complete-VesperCheck $first "host"
    Complete-VesperCheck $second "guest"
    foreach ($scene in @("host","guest")) {
        Get-Content -LiteralPath (Join-Path $folder "$scene.ready")
        Get-Content -LiteralPath (Join-Path $folder "$scene.pass")
    }
    $sent=(Get-FileHash -LiteralPath (Join-Path $folder "fixture.dat")).Hash
    $saved=(Get-FileHash -LiteralPath (Join-Path $folder "copy.dat")).Hash
    if ($sent -ne $saved) {throw "File digest mismatch"}
    Write-Output "SHA-256  $sent"
    if (!(Test-Path -LiteralPath (Join-Path $folder "float.png"))){throw "No floating window"}
}
