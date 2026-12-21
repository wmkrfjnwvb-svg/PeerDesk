# M159 build/vs_toolchain.py and build/toolchain/win/setup_toolchain.py
# require this SDK even for Release. Only provision disposable hosted workers.
$ErrorActionPreference = 'Stop'
if ($env:PDR_RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:RUNNER_OS -ne 'Windows') {
    throw 'This SDK provisioning step requires a GitHub-hosted Windows runner.'
}
$version = '10.0.28000.0'
$kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10'
$installer = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer'
$vs = & (Join-Path $installer 'vswhere.exe') -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if ($LASTEXITCODE -ne 0 -or !$vs) { throw 'Cannot find Visual Studio with the x86/x64 C++ tools.' }

function Get-MissingSdkFiles {
    $paths = @(
        "Include\$version\um\Windows.h", "Include\$version\shared\sdkddkver.h",
        "Include\$version\ucrt\stdio.h", "bin\$version\x64\rc.exe",
        "bin\$version\x64\mt.exe", "bin\$version\x64\midl.exe"
    )
    foreach ($target in 'x86', 'x64') {
        $paths += "Lib\$version\um\$target\kernel32.lib", "Lib\$version\ucrt\$target\ucrt.lib"
    }
    foreach ($path in $paths) {
        if (!(Test-Path -LiteralPath (Join-Path $kits $path) -PathType Leaf)) { $path }
    }
}

function Invoke-HostedInstaller([string]$File, [string[]]$Flags) {
    $proc = Start-Process -FilePath $File -WorkingDirectory $env:RUNNER_TEMP -ArgumentList $Flags -Wait -PassThru
    if ($proc.ExitCode -notin 0, 3010) {
        throw "Installer $File exited with code $($proc.ExitCode)"
    }
}

if (Get-MissingSdkFiles) {
    Write-Host "Installing Windows SDK $version for $vs"
    Invoke-HostedInstaller -File (Join-Path $installer 'setup.exe') -Flags @(
        'modify', '--installPath', ('"' + $vs + '"'), '--quiet', '--norestart', '--nocache',
        '--add', 'Microsoft.VisualStudio.Component.Windows11SDK.28000'
    )
    $missing = @(Get-MissingSdkFiles)
    if ($missing.Count) { throw "Missing Windows SDK files after VS setup: $missing" }
}

# The VS component may not include Debugging Tools. Chromium copies dbghelp
# even for non-debug builds. Download only the matching Microsoft bootstrapper.
$dbg = Join-Path $kits 'Debuggers\x64\dbghelp.dll'
if (!(Test-Path -LiteralPath $dbg -PathType Leaf)) {
    $url = 'https://download.visualstudio.microsoft.com/download/pr/8d861047-d6bf-46c3-895e-2ceca5bd8fee/Win11Sdk/Aug2026Servicing28000/winsdksetup.exe'
    $sha = 'B534D37A1F3140C8BE1298ED88855B8CBDDC35D2626C4D0AFD39F186A4B578E3'
    $file = Join-Path $env:RUNNER_TEMP 'winsdksetup.exe'
    Invoke-WebRequest -Uri $url -OutFile $file
    if ((Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash -ne $sha) {
        throw 'Windows SDK installer digest mismatch'
    }
    $signature = Get-AuthenticodeSignature -LiteralPath $file
    if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch '(^|, )O=Microsoft Corporation(,|$)') {
        throw 'Windows SDK installer is not signed by Microsoft'
    }
    Invoke-HostedInstaller -File $file -Flags @('/features', 'OptionId.WindowsDesktopDebuggers', '/quiet', '/norestart')
    if (!(Test-Path -LiteralPath $dbg -PathType Leaf)) { throw "Required $dbg is unavailable" }
}

# Match both environments requested during M159 GN generation.
$vcvars = Join-Path $vs 'VC\Auxiliary\Build\vcvarsall.bat'
foreach ($arch in 'amd64', 'amd64_x86') {
    $command = 'call "{0}" {1} {2} && set WindowsSDKVersion&& where.exe cl.exe && where.exe rc.exe' -f $vcvars, $arch, $version
    $lines = & $env:ComSpec /d /c $command
    $code = $LASTEXITCODE
    $lines | Write-Host
    $selected = ($lines -match '^WindowsSDKVersion=') -replace '^WindowsSDKVersion=', ''
    if ($code -ne 0 -or !$selected -or "$selected".Trim().TrimEnd('\') -ne $version) {
        throw "vcvarsall failed to select SDK $version for $arch"
    }
}

# Use the instance we actually validated when more than one edition is present.
"GYP_MSVS_OVERRIDE_PATH=$vs" | Out-File -FilePath $env:GITHUB_ENV -Encoding utf8 -Append
