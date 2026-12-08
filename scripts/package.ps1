# Makes the installer from the release build: signs queqiao-viewer.exe, queqiao-agent.exe and queqiao-service.exe
# (scripts\sign.ps1), builds and signs the virtual display driver (drivers\queqiao-idd\scripts\build.ps1), packs them
# into queqiao-setup.exe (queqiao-setup pack), signs that too, and prints its SHA-256.
# Output: target\package\queqiao-setup-<version>.exe. For now the signature is the test certificate's: the one whose
# thumbprint packaging\windows\signing-certificate.txt holds, the only one the installer trusts (checked here).
# -Ship: a shipping build first (target\ship, a plain cargo build: without the options for the tests, which the test
# build target\release has), checked to refuse those options; anything meant for people must be made so.
# -Server host:port -Pin <SHA-256 hex>: the account server built in, with its certificate's fingerprint; with -Ship
# only. The login form then shows no server fields. Not secret (every program that connects shows it), but given here
# rather than kept in the public repository. A -Ship installer without them asks every new person for a server and
# its SHA-256 (the v0.1.0 release did, 2026-11-30): refused unless -NoServer says it is meant so (a self-hosted server).
# -NoDriver: an installer without the display driver (a build PC without the Windows Driver Kit): Super Screen is then
# not available where it is installed.
# The game controllers' bus (ViGEmBus) goes in as its official setup, unchanged: packaging\windows\vigembus.txt pins it.
# Taken from target\third-party, downloaded from its release when missing; packed only with the pinned SHA-256 and a
# valid signature. -NoGamepadDriver: an installer without it (game controllers then only where another program put a
# bus in).
# VB-CABLE (the virtual audio cable a viewer's microphone is heard through) goes in as its package, unchanged, always
# (installed without a choice, the user 2026-12-08): packaging\windows\vbcable.txt pins it. Taken from
# target\third-party, downloaded from VB-Audio when missing; packed only with the pinned SHA-256, its setup's and its
# driver catalog's signatures valid.
# Usage: scripts\package.ps1 [-Ship (-Server <host:port> -Pin <sha256> | -NoServer) | -Bin <release folder, default target\release>] [-NoTimestamp] [-NoDriver] [-NoGamepadDriver]
# Prints PACKAGE_PASS <file> <sha256> or PACKAGE_FAIL <reason>. ASCII only.
param([string]$Bin = '', [switch]$Ship, [string]$Server = '', [string]$Pin = '', [switch]$NoServer, [switch]$NoTimestamp, [switch]$NoDriver, [switch]$NoGamepadDriver)
$ErrorActionPreference = 'Continue'
$root = Split-Path -Parent $PSScriptRoot
if ($Ship -and $Bin) { 'PACKAGE_FAIL -Ship builds its own programs: no -Bin with it'; return }
if (($Server -or $Pin) -and -not $Ship) { 'PACKAGE_FAIL -Server and -Pin go with -Ship'; return }
if ($Ship -and -not $Server -and -not $NoServer) { 'PACKAGE_FAIL -Ship needs -Server and -Pin (built in: new people see no server fields), or -NoServer for a self-hosted server'; return }
if ($NoServer -and $Server) { 'PACKAGE_FAIL -NoServer and -Server: one or the other'; return }
if (($Server -and -not $Pin) -or ($Pin -and -not $Server)) { 'PACKAGE_FAIL -Server and -Pin go together'; return }
if ($Server -and $Server -notmatch '^(\[[0-9A-Fa-f:]+\]|[A-Za-z0-9.-]+):\d{1,5}$') { "PACKAGE_FAIL -Server $Server is not host:port"; return }
if ($Pin -and $Pin -notmatch '^[0-9a-f]{64}$') { 'PACKAGE_FAIL -Pin is not a SHA-256 fingerprint (64 lowercase hex digits)'; return }
if ($Ship) {
    # libopus is built with CMake: Visual Studio's, as in scripts\check.ps1, when none is on the PATH.
    if (-not (Get-Command cmake -ErrorAction SilentlyContinue)) {
        $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
        $vsRoot = if (Test-Path -LiteralPath $vswhere) { & $vswhere -latest -products * -property installationPath } else { $null }
        if ($vsRoot) { $env:Path = (Join-Path $vsRoot 'Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin') + ";$env:Path" }
    }
    if (-not (Get-Command nasm -ErrorAction SilentlyContinue)) { 'WARNING nasm not on PATH: OpenH264 is built without its assembly (about 5x slower)' }
    $cargo = "$env:USERPROFILE\.cargo\bin\cargo.exe"
    # The build machine's folders out of the programs: Rust keeps each library's source path for its error messages
    # (C:\Users\<name>\.cargo\registry\src\<mirror>\...: the builder's user name and mirror, the security review of
    # 2026-11-26). Rewritten to "cargo\..." and "rustup\..."; separated by 0x1F, so a path with spaces stays whole.
    $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { "$env:USERPROFILE\.cargo" }
    $rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { "$env:USERPROFILE\.rustup" }
    $remap = @("--remap-path-prefix=$cargoHome=cargo", "--remap-path-prefix=$rustupHome=rustup", "--remap-path-prefix=$root=queqiao")
    # CARGO_ENCODED_RUSTFLAGS replaces the rustflags of .cargo\config.toml (Cargo takes the first source of flags it
    # finds and merges none), so they are given again here. Without them (2026-11-28 to 12-04) the shipped programs
    # needed the Visual C++ runtime (a new Windows 10 has none: the installer did not start, "DLL not found"
    # 0xC0000135) and took DLLs from their own folder again. Checked in the programs below.
    $config = @('-Ctarget-feature=+crt-static', '-Clink-arg=/DEPENDENTLOADFLAG:0x800')
    $env:CARGO_ENCODED_RUSTFLAGS = ($config + $remap) -join [char]0x1F
    # The C libraries keep their files' paths too (libopus' checks: 260 of them in the agent): MSVC trims the start
    # of those with /d1trimfile. The flags are split at spaces, so a Cargo folder with a space in it cannot be given
    # (the check below then says so).
    $cflags, $cxxflags = $env:CFLAGS, $env:CXXFLAGS
    if ($cargoHome -notmatch ' ') {
        $env:CFLAGS = "$cflags /d1trimfile:$cargoHome\".Trim()
        $env:CXXFLAGS = "$cxxflags /d1trimfile:$cargoHome\".Trim()
    }
    # The built-in server (queqiao-account's DEFAULT_SERVER / DEFAULT_PIN; cargo builds again when they change). Set
    # either way, so one from the environment never slips in unasked.
    $env:QUEQIAO_DEFAULT_SERVER, $env:QUEQIAO_DEFAULT_PIN = $Server, $Pin
    if (-not $Server) { Remove-Item Env:\QUEQIAO_DEFAULT_SERVER, Env:\QUEQIAO_DEFAULT_PIN -ErrorAction SilentlyContinue }
    "server built in: $(if ($Server) { "$Server (pin $($Pin.Substring(0, 16))...)" } else { 'none (typed in the login form)' })"
    $built = @(& $cargo build --release --target-dir (Join-Path $root 'target\ship') -p queqiao-agent -p queqiao-viewer -p queqiao-service -p queqiao-setup 2>&1 | ForEach-Object { "$_" })
    Remove-Item Env:\CARGO_ENCODED_RUSTFLAGS, Env:\QUEQIAO_DEFAULT_SERVER, Env:\QUEQIAO_DEFAULT_PIN -ErrorAction SilentlyContinue
    $env:CFLAGS, $env:CXXFLAGS = $cflags, $cxxflags
    if ($LASTEXITCODE) { $built | Select-Object -Last 15; 'PACKAGE_FAIL the shipping build'; return }
    $Bin = Join-Path $root 'target\ship\release'
    # Each program must refuse an option for the tests at once (exit code 2) instead of acting on it.
    foreach ($probe in @(@('queqiao-agent.exe', '--listen 127.0.0.1:9'), @('queqiao-viewer.exe', '--connect 127.0.0.1:9'))) {
        $process = Start-Process -FilePath (Join-Path $Bin $probe[0]) -ArgumentList $probe[1] -PassThru -WindowStyle Hidden
        if (-not $process.WaitForExit(15000)) { Stop-Process -Id $process.Id -Force; "PACKAGE_FAIL $($probe[0]) $($probe[1]) was not refused"; return }
        if ($process.ExitCode -ne 2) { "PACKAGE_FAIL $($probe[0]) $($probe[1]): exit code $($process.ExitCode), not 2"; return }
        "refused as it should: $($probe[0]) $($probe[1])"
    }
    # The service reads all its options before it does anything: the unknown last one stops even a test build, and
    # the message says which option it refused.
    $said = "$(& (Join-Path $Bin 'queqiao-service.exe') install --agent-arguments x --never-an-option 2>&1)"
    if ($said -notmatch 'unknown option --agent-arguments') { "PACKAGE_FAIL queqiao-service.exe took --agent-arguments ($said)"; return }
    'refused as it should: queqiao-service.exe install --agent-arguments'
    # Nothing of the build machine in what ships: its user folder, Cargo's and rustup's (as text or UTF-16).
    foreach ($exe in 'queqiao-agent.exe', 'queqiao-viewer.exe', 'queqiao-service.exe', 'queqiao-setup.exe') {
        $bytes = [IO.File]::ReadAllBytes((Join-Path $Bin $exe))
        $decoded = @([Text.Encoding]::ASCII.GetString($bytes), [Text.Encoding]::Unicode.GetString($bytes))
        foreach ($folder in @($env:USERPROFILE, $cargoHome, $rustupHome) | Where-Object { $_ }) {
            if (@($decoded | Where-Object { $_.IndexOf($folder, [StringComparison]::OrdinalIgnoreCase) -ge 0 }).Count) {
                "PACKAGE_FAIL $exe holds the build machine's folder $folder"
                return
            }
        }
    }
    'no build machine folders in the programs'
    # The DLLs a program imports (import and delay-import tables) and its DependentLoadFlags, from its PE headers.
    function Get-PeLoad([string]$Path) {
        $d = [IO.File]::ReadAllBytes($Path)
        $pe = [BitConverter]::ToInt32($d, 0x3C)
        if ([BitConverter]::ToUInt16($d, $pe + 24) -ne 0x20B) { throw "${Path}: not a 64-bit program" }
        $count = [BitConverter]::ToUInt16($d, $pe + 6)
        $dirs = $pe + 24 + 112
        $sections = $pe + 24 + [BitConverter]::ToUInt16($d, $pe + 20)
        $at = {
            param([long]$Rva)
            for ($i = 0; $i -lt $count; $i++) {
                $s = $sections + 40 * $i
                $va = [long][BitConverter]::ToUInt32($d, $s + 12)
                $size = [Math]::Max([long][BitConverter]::ToUInt32($d, $s + 8), [long][BitConverter]::ToUInt32($d, $s + 16))
                if ($Rva -ge $va -and $Rva -lt $va + $size) { return [int]($Rva - $va + [BitConverter]::ToUInt32($d, $s + 20)) }
            }
            throw ("${Path}: address 0x{0:X} in no section" -f $Rva)
        }
        $dlls = foreach ($table in @(@{ Index = 1; Entry = 20; Name = 12 }, @{ Index = 13; Entry = 32; Name = 4 })) {
            $rva = [BitConverter]::ToUInt32($d, $dirs + 8 * $table.Index)
            if (-not $rva) { continue }
            for ($o = & $at $rva; ($name = [BitConverter]::ToUInt32($d, $o + $table.Name)) -ne 0; $o += $table.Entry) {
                $n = & $at $name
                [Text.Encoding]::ASCII.GetString($d, $n, [Array]::IndexOf($d, [byte]0, $n) - $n)
            }
        }
        $flags = 0
        $loadConfig = [BitConverter]::ToUInt32($d, $dirs + 8 * 10)
        if ($loadConfig) {
            $c = & $at $loadConfig
            if ([BitConverter]::ToUInt32($d, $c) -ge 0x50) { $flags = [BitConverter]::ToUInt16($d, $c + 0x4E) }
        }
        [pscustomobject]@{ Dlls = @($dlls); DependentLoadFlags = $flags }
    }
    # The flags given to the build above, seen in the programs: the C runtime built in (no VCRUNTIME140.dll, nor the
    # Universal CRT's api-ms-win-crt-* DLLs) and imports from System32 only.
    foreach ($exe in 'queqiao-agent.exe', 'queqiao-viewer.exe', 'queqiao-service.exe', 'queqiao-setup.exe') {
        $load = Get-PeLoad (Join-Path $Bin $exe)
        $runtime = @($load.Dlls | Where-Object { $_ -match '^(vcruntime|msvcp|ucrtbase|api-ms-win-crt-)' })
        if ($runtime.Count) { "PACKAGE_FAIL $exe needs the C runtime: $($runtime -join ', ')"; return }
        if ($load.DependentLoadFlags -ne 0x800) { "PACKAGE_FAIL $exe takes DLLs from its own folder: DependentLoadFlags 0x{0:X}, not 0x800" -f $load.DependentLoadFlags; return }
    }
    'C runtime built in, DLLs from System32 only'
    # The test key is never trusted by what ships (security review 2026-11-27): its private half lies on the build PC.
    $libText = Get-Content -Raw -LiteralPath (Join-Path $root 'crates\queqiao-update\src\lib.rs')
    $testKey = [regex]::Match($libText, 'pub const TEST_KEY: &str = "([0-9a-f]{64})"').Groups[1].Value
    $releaseKey = [regex]::Match($libText, 'pub const RELEASE_KEY: &str = "([0-9a-f]{64})"').Groups[1].Value
    if (-not $testKey -or -not $releaseKey) { 'PACKAGE_FAIL TEST_KEY or RELEASE_KEY not found in queqiao-update'; return }
    foreach ($exe in 'queqiao-agent.exe', 'queqiao-service.exe', 'queqiao-setup.exe') {
        $text = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes((Join-Path $Bin $exe)))
        if ($text.IndexOf($testKey) -ge 0) { "PACKAGE_FAIL $exe holds the test key"; return }
        if ($text.IndexOf($releaseKey) -lt 0) { "PACKAGE_FAIL $exe does not hold the release key"; return }
    }
    if ($releaseKey -match '^0+$') { 'release key: none yet (placeholder): these programs take no update' } else { "release key: $($releaseKey.Substring(0, 16))... (not the test key)" }
    # The server asked for is in the programs that log in.
    if ($Server) {
        foreach ($exe in 'queqiao-agent.exe', 'queqiao-viewer.exe') {
            $text = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes((Join-Path $Bin $exe)))
            if ($text.IndexOf($Server) -lt 0 -or $text.IndexOf($Pin) -lt 0) { "PACKAGE_FAIL $exe does not have the server $Server built in"; return }
        }
        "server built in (agent, viewer): $Server"
    }
}
$release = if ($Bin) { $Bin } else { Join-Path $root 'target\release' }
$programs = @('queqiao-viewer.exe', 'queqiao-agent.exe', 'queqiao-service.exe') | ForEach-Object { Join-Path $release $_ }
foreach ($program in $programs + (Join-Path $release 'queqiao-setup.exe')) {
    if (-not (Test-Path -LiteralPath $program)) { "PACKAGE_FAIL $program is missing (build the release first)"; return }
}
# The licence and the third-party notices go with the programs (the notices' licences ask for them in every copy);
# text, so packed as they are, not signed.
$texts = @('LICENSE', 'THIRD_PARTY_NOTICES.md') | ForEach-Object { Join-Path $root $_ }
foreach ($text in $texts) {
    if (-not (Test-Path -LiteralPath $text)) { "PACKAGE_FAIL $text is missing"; return }
}
$version = ((& (Join-Path $release 'queqiao-agent.exe') --version 2>$null | Select-Object -First 1) -split ' ')[1]
if (-not $version) { $version = '0.0.0' }
$pinnedFile = Join-Path $root 'packaging\windows\signing-certificate.txt'
$pinned = @(Get-Content -LiteralPath $pinnedFile -ErrorAction SilentlyContinue | Where-Object { $_ -match '^[0-9A-Fa-f]{40}$' })[0]
if (-not $pinned) { "PACKAGE_FAIL no thumbprint in $pinnedFile"; return }
$signArgs = @{ Thumbprint = $pinned }
if ($NoTimestamp) { $signArgs.NoTimestamp = $true }

$signed = @(& (Join-Path $PSScriptRoot 'sign.ps1') -Files $programs @signArgs)
$signed | Where-Object { $_ -notmatch '^certificate:' }
if ($signed[-1] -ne 'SIGN_PASS') { 'PACKAGE_FAIL signing the programs'; return }

# The virtual display driver (Super Screen): built from drivers\queqiao-idd and signed with the programs' certificate,
# whose public part (queqiao-signing.cer) goes with it: the installer trusts it on the machine (Trusted Root and Trusted
# Publishers), as Windows wants for a package signed with our own certificate, then installs the driver. In its own
# PowerShell, so the Build Tools' environment it sets up stays there.
$driverFiles = @()
if ($NoDriver) {
    'WARNING no display driver (-NoDriver): Super Screen will not be available where this installer installs'
} else {
    $driverOut = Join-Path $root $(if ($Ship) { 'target\ship\queqiao-idd' } else { 'target\queqiao-idd' })
    $driverArgs = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $root 'drivers\queqiao-idd\scripts\build.ps1'), '-Out', $driverOut, '-Thumbprint', $pinned)
    if ($NoTimestamp) { $driverArgs += '-NoTimestamp' }
    $driverBuild = @(& powershell.exe @driverArgs 2>&1 | ForEach-Object { "$_" })
    if ($driverBuild[-1] -ne 'BUILD_PASS') { $driverBuild | Select-Object -Last 15; 'PACKAGE_FAIL building the display driver'; return }
    $driverBuild | Where-Object { $_ -match '^DRIVER_VERSION' } | ForEach-Object { "display driver $(($_ -split ' ')[1])" }
    $driverFiles = @('QueqiaoIdd.inf', 'QueqiaoIdd.dll', 'QueqiaoIdd.cat', 'queqiao-signing.cer') | ForEach-Object { Join-Path $driverOut "package\$_" }
    foreach ($file in $driverFiles) {
        if (-not (Test-Path -LiteralPath $file)) { "PACKAGE_FAIL $file is missing"; return }
    }
    # The driver's DLL and catalog signed by the programs' certificate, and the .cer its public part only.
    $signer = (Get-AuthenticodeSignature -LiteralPath $programs[0]).SignerCertificate.Thumbprint
    $public = New-Object Security.Cryptography.X509Certificates.X509Certificate2 $driverFiles[3]
    if ($public.HasPrivateKey -or $public.Thumbprint -ne $signer) { 'PACKAGE_FAIL queqiao-signing.cer is not the public part of the certificate the programs are signed with'; return }
    # The installer trusts only the pinned certificate: one signed with another would install no driver.
    if ($signer -ne $pinned) { "PACKAGE_FAIL signed with $signer, but the installer trusts only $pinned ($pinnedFile)"; return }
    $authority = $public.Extensions | Where-Object { $_.Oid.Value -eq '2.5.29.19' }
    if (-not $authority -or $authority.CertificateAuthority) { 'PACKAGE_FAIL the signing certificate is not marked as no authority (Basic Constraints CA:FALSE)'; return }
    foreach ($file in $driverFiles[1], $driverFiles[2]) {
        if ((Get-AuthenticodeSignature -LiteralPath $file).SignerCertificate.Thumbprint -ne $signer) { "PACKAGE_FAIL $file is not signed with the programs' certificate"; return }
    }
    # Nothing of the build machine in the driver either (its PDB path keeps only the name: /PDBALTPATH).
    $bytes = [IO.File]::ReadAllBytes($driverFiles[1])
    $decoded = @([Text.Encoding]::ASCII.GetString($bytes), [Text.Encoding]::Unicode.GetString($bytes))
    if (@($decoded | Where-Object { $_.IndexOf($env:USERPROFILE, [StringComparison]::OrdinalIgnoreCase) -ge 0 -or $_.IndexOf($root, [StringComparison]::OrdinalIgnoreCase) -ge 0 }).Count) {
        'PACKAGE_FAIL QueqiaoIdd.dll holds the build machine''s folders'; return
    }
    "display driver signed by $($public.Subject) ($($public.Thumbprint)), certificate public part only"
}

# The game controllers' bus: ViGEmBus' official setup as pinned, its publisher's signature valid.
$padFiles = @()
if ($NoGamepadDriver) {
    'WARNING no game controller bus (-NoGamepadDriver): game controllers only where another program put ViGEmBus in'
} else {
    $pinnedPad = @{}
    Get-Content -LiteralPath (Join-Path $root 'packaging\windows\vigembus.txt') | Where-Object { $_ -match '^(file|sha256|url) (\S+)$' } | ForEach-Object { $pinnedPad[$Matches[1]] = $Matches[2] }
    if ($pinnedPad.Count -ne 3) { 'PACKAGE_FAIL packaging\windows\vigembus.txt lacks file, sha256 or url'; return }
    $thirdParty = Join-Path $root 'target\third-party'
    New-Item -ItemType Directory -Force $thirdParty | Out-Null
    $padSetup = Join-Path $thirdParty $pinnedPad.file
    if (-not (Test-Path -LiteralPath $padSetup)) {
        # Kept under its own name only once it is the pinned file (a broken download is not left in its place).
        $download = "$padSetup.download"
        Remove-Item -LiteralPath $download -ErrorAction SilentlyContinue
        [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
        try { Invoke-WebRequest -UseBasicParsing -Uri $pinnedPad.url -OutFile $download } catch { "PACKAGE_FAIL downloading $($pinnedPad.url): $_"; return }
        $got = (Get-FileHash -LiteralPath $download -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($got -ne $pinnedPad.sha256) { Remove-Item -LiteralPath $download; "PACKAGE_FAIL $($pinnedPad.url) gave SHA-256 $got, not the pinned $($pinnedPad.sha256)"; return }
        Move-Item -LiteralPath $download -Destination $padSetup
    }
    $padHash = (Get-FileHash -LiteralPath $padSetup -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($padHash -ne $pinnedPad.sha256) { "PACKAGE_FAIL $padSetup has SHA-256 $padHash, not the pinned $($pinnedPad.sha256)"; return }
    $padSignature = Get-AuthenticodeSignature -LiteralPath $padSetup
    if ($padSignature.Status -ne 'Valid') { "PACKAGE_FAIL $padSetup's signature is $($padSignature.Status)"; return }
    "game controller bus: $($pinnedPad.file), signed by $($padSignature.SignerCertificate.Subject)"
    $padFiles = @($padSetup)
}

# The virtual audio cable: VB-CABLE's package as pinned; the setup in it and its 64-bit driver's catalog signed.
$pinnedCable = @{}
Get-Content -LiteralPath (Join-Path $root 'packaging\windows\vbcable.txt') | Where-Object { $_ -match '^(file|sha256|url|setup) (\S+)$' } | ForEach-Object { $pinnedCable[$Matches[1]] = $Matches[2] }
if ($pinnedCable.Count -ne 4) { 'PACKAGE_FAIL packaging\windows\vbcable.txt lacks file, sha256, url or setup'; return }
$cableFolder = Join-Path $root 'target\third-party'
New-Item -ItemType Directory -Force $cableFolder | Out-Null
$cablePackage = Join-Path $cableFolder $pinnedCable.file
if (-not (Test-Path -LiteralPath $cablePackage)) {
    # Kept under its own name only once it is the pinned file (a broken download is not left in its place).
    $download = "$cablePackage.download"
    Remove-Item -LiteralPath $download -ErrorAction SilentlyContinue
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    try { Invoke-WebRequest -UseBasicParsing -Uri $pinnedCable.url -OutFile $download } catch { "PACKAGE_FAIL downloading $($pinnedCable.url): $_"; return }
    $got = (Get-FileHash -LiteralPath $download -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($got -ne $pinnedCable.sha256) { Remove-Item -LiteralPath $download; "PACKAGE_FAIL $($pinnedCable.url) gave SHA-256 $got, not the pinned $($pinnedCable.sha256)"; return }
    Move-Item -LiteralPath $download -Destination $cablePackage
}
$cableHash = (Get-FileHash -LiteralPath $cablePackage -Algorithm SHA256).Hash.ToLowerInvariant()
if ($cableHash -ne $pinnedCable.sha256) { "PACKAGE_FAIL $cablePackage has SHA-256 $cableHash, not the pinned $($pinnedCable.sha256)"; return }
# Unpacked into a folder of its own for the check only (the installer carries the package as it is).
$cableCheck = Join-Path $cableFolder 'vbcable-check'
Remove-Item -LiteralPath $cableCheck -Recurse -Force -ErrorAction SilentlyContinue
Expand-Archive -LiteralPath $cablePackage -DestinationPath $cableCheck
foreach ($file in @($pinnedCable.setup, 'vbaudio_cable64_win10.cat')) {
    $cableSignature = Get-AuthenticodeSignature -LiteralPath (Join-Path $cableCheck $file)
    if ($cableSignature.Status -ne 'Valid') { Remove-Item -LiteralPath $cableCheck -Recurse -Force; "PACKAGE_FAIL $file in $($pinnedCable.file): its signature is $($cableSignature.Status)"; return }
    "virtual audio cable: $file signed by $($cableSignature.SignerCertificate.Subject)"
}
Remove-Item -LiteralPath $cableCheck -Recurse -Force
$cableFiles = @($cablePackage)

$out = Join-Path $root 'target\package'
New-Item -ItemType Directory -Force $out | Out-Null
$installer = Join-Path $out "queqiao-setup-$version.exe"
Remove-Item -LiteralPath $installer -ErrorAction SilentlyContinue
$packed = @(& (Join-Path $release 'queqiao-setup.exe') pack --output $installer @programs @texts @driverFiles @padFiles @cableFiles 2>&1 | ForEach-Object { "$_" })
$packed
if (-not (Test-Path -LiteralPath $installer)) { 'PACKAGE_FAIL packing'; return }

$signedSetup = @(& (Join-Path $PSScriptRoot 'sign.ps1') -Files $installer @signArgs)
$signedSetup | Where-Object { $_ -notmatch '^certificate:' }
if ($signedSetup[-1] -ne 'SIGN_PASS') { 'PACKAGE_FAIL signing the installer'; return }
"PACKAGE_PASS $installer $((Get-FileHash -LiteralPath $installer -Algorithm SHA256).Hash)"
