$ErrorActionPreference='Stop'
Set-Location $PSScriptRoot
$csc="$env:windir\Microsoft.NET\Framework64\v4.0.30319\csc.exe"
$flags=@('/nologo','/optimize+','/platform:x64','/r:Accessibility.dll','/warnaserror+','/codepage:65001')
& $csc @flags /out:Tests.exe /main:Tests Tests.cs Controls.cs
if ($LASTEXITCODE) {exit $LASTEXITCODE}
& .\Tests.exe
if ($LASTEXITCODE) {exit $LASTEXITCODE}
& $csc @flags /out:CloudControls.exe Controls.cs
exit $LASTEXITCODE
