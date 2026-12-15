# Run after tests/package.py. No certificate import or installation.
param(
 [switch]$Development,
 [string]$Thumbprint,
 [string]$BaseUri,
 [string]$TimestampUri
)
$ErrorActionPreference="Stop"
Set-Location (Join-Path $PSScriptRoot "..")
$root=(Get-Location).Path
$kit=(Get-ChildItem -Path "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\makeappx.exe" | Sort-Object FullName -Descending | Select-Object -First 1).DirectoryName
if(!$kit){throw "Windows SDK missing"}
$version=(Get-Item -LiteralPath dist\Vesper.exe).VersionInfo.FileVersion + ".0"
if($version -notmatch '^\d+\.\d+\.\d+\.0$'){throw "Invalid package version"}
$stage=Join-Path "$root\checks" ("msix-"+[guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path "$stage\Assets" | Out-Null
Copy-Item -LiteralPath "dist\Vesper.exe","dist\Third party notices.txt","dist\Start here.txt" -Destination $stage
if(!$env:BROWSER_EXE){$env:BROWSER_EXE="${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe"}
node tests/icon.cjs "$stage\Assets"
if($LASTEXITCODE){throw "Failed to render app icons"}
if($Development){
    $publisher="CN=Vesper Local Test"
    $identity="Vesper.LocalTest"
    $name="Vesper-development"
    $BaseUri="https://localhost:47717/vesper"
}else{
    if($Thumbprint -notmatch '^[a-fA-F0-9]{40}$' -or $BaseUri -notmatch '^https://[a-zA-Z0-9./_-]+$' -or $TimestampUri -notmatch '^https://[a-zA-Z0-9./_-]+$'){throw "Specify a trusted code-signing thumbprint, HTTPS BaseUri and TimestampUri, or use -Development for local checks."}
    $cert=Get-Item -LiteralPath "Cert:\CurrentUser\My\$Thumbprint"
    if(!$cert.HasPrivateKey -or !$cert.Verify()){throw "A trusted certificate with its signing key is required"}
    $publisher=[Security.SecurityElement]::Escape($cert.Subject)
    $identity="KerimSabic.Vesper"
    $name="Vesper"
}
$packageName="$name-x64.msix"
$package="$root\dist\$packageName"
$manifest=@"
<?xml version="1.0" encoding="utf-8"?>
<Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10"
 xmlns:uap="http://schemas.microsoft.com/appx/manifest/uap/windows10"
 xmlns:rescap="http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities"
 IgnorableNamespaces="uap rescap">
 <Identity Name="$identity" Version="$version" Publisher="$publisher" ProcessorArchitecture="x64" />
 <Properties>
  <DisplayName>Vesper</DisplayName><PublisherDisplayName>Vesper</PublisherDisplayName>
  <Logo>Assets\Logo50.png</Logo>
 </Properties>
 <Dependencies><TargetDeviceFamily Name="Windows.Desktop" MinVersion="10.0.18362.0" MaxVersionTested="10.0.26100.0"/></Dependencies>
 <Resources><Resource Language="en-us"/></Resources>
 <Applications>
  <Application Id="Vesper" Executable="Vesper.exe" EntryPoint="Windows.FullTrustApplication">
    <uap:VisualElements DisplayName="Vesper" Description="Private calls and screen sharing" BackgroundColor="transparent"
      Square44x44Logo="Assets\Logo44.png" Square150x150Logo="Assets\Logo150.png"/>
  </Application>
 </Applications>
 <Capabilities><rescap:Capability Name="runFullTrust"/></Capabilities>
</Package>
"@
[IO.File]::WriteAllText("$stage\AppxManifest.xml",$manifest)
& "$kit\makeappx.exe" pack /o /d $stage /p $package
if($LASTEXITCODE){throw "MSIX packaging failed"}
if($Development){
    # A fresh, disposable signing identity. Not installed or trusted by Windows.
    $rsa=[Security.Cryptography.RSA]::Create(3072)
    $request=[Security.Cryptography.X509Certificates.CertificateRequest]::new($publisher,$rsa,[Security.Cryptography.HashAlgorithmName]::SHA256,[Security.Cryptography.RSASignaturePadding]::Pkcs1)
    $eku=[Security.Cryptography.OidCollection]::new()
    [void]$eku.Add([Security.Cryptography.Oid]::new("1.3.6.1.5.5.7.3.3"))
    $request.CertificateExtensions.Add([Security.Cryptography.X509Certificates.X509EnhancedKeyUsageExtension]::new($eku,$true))
    $cert=$request.CreateSelfSigned([DateTimeOffset]::Now.AddMinutes(-10),[DateTimeOffset]::Now.AddDays(10))
    $secret=[guid]::NewGuid().ToString("N")
    $keyFile=[IO.Path]::Combine([IO.Path]::GetTempPath(),[IO.Path]::GetRandomFileName()+".pfx")
    $f=[IO.FileStream]::new($keyFile,[IO.FileMode]::CreateNew,[IO.FileAccess]::ReadWrite,[IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete,4096,[IO.FileOptions]::None)
    try {
        $data=$cert.Export([Security.Cryptography.X509Certificates.X509ContentType]::Pfx,$secret)
        $f.Write($data,0,$data.Length)
        $f.Flush()
        $f.Dispose()
        & "$kit\signtool.exe" sign /fd SHA256 /f $keyFile /p $secret $package
        if($LASTEXITCODE){throw "Development signing failed"}
    }finally{$f.Dispose();$rsa.Dispose();Remove-Item -LiteralPath $keyFile -Force}
} else {
    & "$kit\signtool.exe" sign /fd SHA256 /sha1 $Thumbprint /tr $TimestampUri /td SHA256 $package
    if($LASTEXITCODE){throw "Signing failed"}
    & "$kit\signtool.exe" verify /pa $package
    if($LASTEXITCODE){throw "Publisher validation failed"}
}
$feed=@"
<?xml version="1.0" encoding="utf-8"?>
<AppInstaller xmlns="http://schemas.microsoft.com/appx/appinstaller/2018" Version="$version" Uri="$BaseUri/$name.appinstaller">
 <MainPackage Name="$identity" Publisher="$publisher" Version="$version" ProcessorArchitecture="x64" Uri="$BaseUri/$packageName"/>
 <UpdateSettings>
   <OnLaunch HoursBetweenUpdateChecks="6" ShowPrompt="false" UpdateBlocksActivation="false"/>
   <AutomaticBackgroundTask/>
 </UpdateSettings>
</AppInstaller>
"@
[IO.File]::WriteAllText("$root\dist\$name.appinstaller",$feed)
Add-Type -AssemblyName System.IO.Compression.FileSystem
Add-Type -AssemblyName System.Security
$zip=[IO.Compression.ZipFile]::OpenRead($package)
try{
    $s=$zip.GetEntry("AppxSignature.p7x").Open()
    $buf=[IO.MemoryStream]::new()
    $s.CopyTo($buf)
    $s.Dispose()
    $cms=[Security.Cryptography.Pkcs.SignedCms]::new()
    $bytes=$buf.ToArray()
    $cms.Decode([byte[]]$bytes[4..($bytes.Length-1)])
    $cms.CheckSignature($true)
    if ($cms.SignerInfos[0].Certificate.Thumbprint -ne $cert.Thumbprint){throw "Publisher mismatch"}
    $s=$zip.GetEntry("Vesper.exe").Open()
    $actual=(Get-FileHash -InputStream $s).Hash
    $s.Dispose()
    if($actual -ne (Get-FileHash "dist\Vesper.exe").Hash){throw "Executable mismatch"}
    if(([xml]$feed).AppInstaller.MainPackage.Version -ne ([xml]$manifest).Package.Identity.Version){throw "Version mismatch"}
    Write-Output "PASS package contents, CMS signature and publisher match, version $version"
    if($Development){Write-Output "Local test only. No Windows trust or hosted updates."}
}finally{$zip.Dispose()}
