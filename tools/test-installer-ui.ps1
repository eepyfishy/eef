[CmdletBinding()]
param([Parameter(Mandatory)][string]$ReleaseDir,[switch]$LayoutOnly,[switch]$NoScreenshots)
$ErrorActionPreference = 'Stop'
$workspace = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$release = (Resolve-Path -LiteralPath $ReleaseDir).Path
$scratch = Join-Path $workspace ('.validation\wizard-test-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $scratch | Out-Null
$savedAppData = $env:APPDATA
$child = $null
$installerHashes = [ordered]@{}
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System;
using System.Text;
using System.Runtime.InteropServices;
public static class EEFWizardTest {
 public delegate bool EnumProc(IntPtr window,IntPtr data);
 [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc callback,IntPtr data);
 [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr window,out uint process);
 [DllImport("user32.dll")] public static extern IntPtr GetDlgItem(IntPtr window,int id);
 // Read cross-process control text through WM_GETTEXT, rather than caption APIs.
 [DllImport("user32.dll",EntryPoint="SendMessageW",CharSet=CharSet.Unicode)] static extern IntPtr ReadText(IntPtr window,uint msg,IntPtr length,StringBuilder text);
 [DllImport("user32.dll",CharSet=CharSet.Unicode)] public static extern int GetWindowLong(IntPtr window,int index);
 [DllImport("user32.dll")] public static extern IntPtr SendMessage(IntPtr window,uint msg,IntPtr w,IntPtr l);
 [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr window,int mode);
 [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr window,IntPtr dc,uint flags);
 [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr window,out Rect rect);
 public struct Rect { public int Left,Top,Right,Bottom; }
 public static IntPtr Find(int process) {
  IntPtr found=IntPtr.Zero;
  EnumWindows((window,data)=>{uint owner;GetWindowThreadProcessId(window,out owner);
   if(owner==process && GetDlgItem(window,101)!=IntPtr.Zero){found=window;return false;}return true;},IntPtr.Zero);
  return found;
 }
 public static string Text(IntPtr window,int id) {var text=new StringBuilder(4096);ReadText(GetDlgItem(window,id),0xD,(IntPtr)text.Capacity,text);return text.ToString();}
 public static bool Shown(IntPtr window,int id) {return (GetWindowLong(GetDlgItem(window,id),-16) & 0x10000000) != 0;}
}
'@
function Click-WizardButton([IntPtr]$Window,[int]$Id) {
    [void][EEFWizardTest]::SendMessage([EEFWizardTest]::GetDlgItem($Window,$Id),0xF5,[IntPtr]::Zero,[IntPtr]::Zero)
}
function Save-WizardImage([IntPtr]$Window,[string]$Path) {
    if ($NoScreenshots) { return }
    # Native themed controls need a visible window to render correctly.
    # Show without activation only for this explicit interactive layout check.
    [void][EEFWizardTest]::ShowWindow($Window,4)
    Start-Sleep -Milliseconds 250
    $bounds = New-Object EEFWizardTest+Rect
    [void][EEFWizardTest]::GetWindowRect($Window,[ref]$bounds)
    $bitmap = New-Object Drawing.Bitmap(($bounds.Right-$bounds.Left),($bounds.Bottom-$bounds.Top))
    $graphics = [Drawing.Graphics]::FromImage($bitmap)
    $dc = $graphics.GetHdc()
    try { [void][EEFWizardTest]::PrintWindow($Window,$dc,2) } finally { $graphics.ReleaseHdc($dc); $graphics.Dispose(); [void][EEFWizardTest]::ShowWindow($Window,0) }
    try { $bitmap.Save($Path,[Drawing.Imaging.ImageFormat]::Png) } finally { $bitmap.Dispose() }
}
try {
    $env:APPDATA = Join-Path $scratch 'appdata'
    foreach ($name in @('eef','eefn')) {
        $installer = Join-Path $release "$name-installer.exe"
        $installerHash = (Get-FileHash -LiteralPath $installer -Algorithm SHA256).Hash.ToLowerInvariant()
        & (Join-Path $PSScriptRoot 'scan-windows.ps1') -Path $installer -ReportPath (Join-Path $scratch "$name-scan.json")
        $destination = Join-Path $scratch $name
        $child = Start-Process -FilePath $installer -ArgumentList @('--install-dir',('"'+$destination+'"'),'--no-launch') -WindowStyle Hidden -PassThru
        $deadline = [DateTime]::UtcNow.AddSeconds(30)
        $window = [IntPtr]::Zero
        while ($window -eq [IntPtr]::Zero -and [DateTime]::UtcNow -lt $deadline) {
            $window = [EEFWizardTest]::Find($child.Id)
            Start-Sleep -Milliseconds 100
        }
        if ($window -eq [IntPtr]::Zero) { throw 'Installer window did not appear' }
        [void][EEFWizardTest]::ShowWindow($window,0)
        if ([EEFWizardTest]::Text($window,201) -notlike 'Welcome to eef*' -or [EEFWizardTest]::Shown($window,101)) { throw 'Welcome page did not precede the options' }
        Save-WizardImage $window (Join-Path $scratch "$name-welcome.png")
        Click-WizardButton $window 105
        if ([EEFWizardTest]::Text($window,201) -ne 'Installation options' -or -not [EEFWizardTest]::Shown($window,101)) { throw 'Options page did not open' }
        if ([EEFWizardTest]::Text($window,101) -ne $destination) { throw 'Folder choice not reflected in setup' }
        # Never change the real firewall from a test.
        if (-not [EEFWizardTest]::Shown($window,111)) { throw 'Firewall option is missing' }
        Click-WizardButton $window 111
        foreach ($id in @(103,104)) {
            if ([EEFWizardTest]::SendMessage([EEFWizardTest]::GetDlgItem($window,$id),0xF0,[IntPtr]::Zero,[IntPtr]::Zero) -ne [IntPtr]::Zero) { throw 'Unexpected startup or launch opt-in' }
        }
        Save-WizardImage $window (Join-Path $scratch "$name-options.png")
        Click-WizardButton $window 103
        Click-WizardButton $window 105
        if ([EEFWizardTest]::Text($window,201) -ne 'Review setup' -or [EEFWizardTest]::Text($window,105) -ne 'Install') { throw 'Review page did not open' }
        $review = [EEFWizardTest]::Text($window,109)
        if (-not $review.Contains($destination) -or $review -notlike '*Start at sign-in  On*' -or $review -notlike '*Open after setup  No*') { throw 'Review did not reflect the installation options' }
        if (Test-Path -LiteralPath $destination) { throw 'Review opened after files had already been written' }
        Click-WizardButton $window 108
        if ([EEFWizardTest]::Text($window,101) -ne $destination -or [EEFWizardTest]::SendMessage([EEFWizardTest]::GetDlgItem($window,103),0xF0,[IntPtr]::Zero,[IntPtr]::Zero) -eq [IntPtr]::Zero) { throw 'Back lost the selected options' }
        Click-WizardButton $window 103
        Click-WizardButton $window 105
        if ([EEFWizardTest]::Text($window,109) -notlike '*Start at sign-in  Off*') { throw 'Revised startup choice did not reach review' }
        if ([EEFWizardTest]::Text($window,109) -notlike '*Let other PCs connect  No change*') { throw 'Firewall choice did not reach review' }
        Save-WizardImage $window (Join-Path $scratch "$name-review.png")
        if ($LayoutOnly) {
            [void][EEFWizardTest]::SendMessage($window,0x10,[IntPtr]::Zero,[IntPtr]::Zero)
            if (-not $child.WaitForExit(10000)) { throw 'Layout check did not close setup' }
            if (Test-Path -LiteralPath $destination) { throw 'Cancelling from review wrote an installation' }
        } else {
            Click-WizardButton $window 105
            $deadline = [DateTime]::UtcNow.AddSeconds(180)
            while ([EEFWizardTest]::Text($window,105) -ne 'Finish' -and [DateTime]::UtcNow -lt $deadline) {
                $status = [EEFWizardTest]::Text($window,107)
                if ($status -like '*needs attention*') { throw $status }
                Start-Sleep -Milliseconds 150
            }
            if ([EEFWizardTest]::Text($window,105) -ne 'Finish' -or [EEFWizardTest]::Text($window,201) -ne 'Installation complete') { throw 'Wizard did not finish' }
            if (-not (Test-Path -LiteralPath (Join-Path $destination "$name.exe"))) { throw 'Wizard did not extract the app' }
            Save-WizardImage $window (Join-Path $scratch "$name-complete.png")
            Click-WizardButton $window 105
            if (-not $child.WaitForExit(10000)) { throw 'Finish did not close setup' }
        }
        $child.Refresh()
        if ($child.ExitCode -ne 0) { throw 'Wizard returned an error' }
        $child = $null
        if ((Get-FileHash -LiteralPath $installer -Algorithm SHA256).Hash -ine $installerHash) {
            throw "The $name installer changed during the wizard test"
        }
        $installerHashes[$name] = $installerHash
    }
    $result=@{passed=$true;products=@('eef','eefn');installer_sha256=$installerHashes;native_wizard=$true;review_before_install=$true;back_preserves_options=$true;isolated_startup=$true;layout_only=[bool]$LayoutOnly}|ConvertTo-Json
    [IO.File]::WriteAllText((Join-Path $scratch 'results.json'),$result,[Text.UTF8Encoding]::new($false))
    Write-Host "Native installer UI validation passed. Evidence: $scratch"
} finally {
    if ($child -and -not $child.HasExited) { $child.Kill() }
    $env:APPDATA = $savedAppData
}
