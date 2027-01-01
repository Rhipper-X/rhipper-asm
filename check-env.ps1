<#
.SYNOPSIS
  Checks Rhipper-ASM build/fixture prerequisites, then lists the repairs and updates it can do and asks which to run.
.EXAMPLE
  powershell -ExecutionPolicy Bypass -File .\check-env.ps1
  .\check-env.ps1 -Only host,windows,ps2
  .\check-env.ps1 -Build               # also cargo build + ras doctor
  .\check-env.ps1 -Repair packages,ps2 # run these without asking; 'all' is what is missing, 'updates' the updates
  .\check-env.ps1 -ReportOnly          # list the repairs, never ask
  .\check-env.ps1 -Offline             # do not look for releases or updates
.NOTES
  FAIL = blocks that group. WARN = optional, partial, or a newer version is out. Exit code: 0 no FAIL, 1 some FAIL, 2 bad arguments.
  Nothing is changed unless a repair is picked. Console SDKs are installed by tools/console-sdk.sh;
  sudo in WSL may ask for a password. An existing consoles.sh is never rewritten.
#>
[CmdletBinding()]
param(
    [string[]]$Only,
    [string]$Distro = 'Ubuntu-24.04',
    [string]$Repo,                  # default: the folder of this script
    [switch]$Build,
    [string[]]$Repair,
    [switch]$ReportOnly,
    [switch]$Offline
)

$ErrorActionPreference = 'Continue'
if (-not $Repo) { $Repo = $PSScriptRoot }
# -File passes "a,b" as one string, so split and validate here.
$groups = 'host','windows','cpu','java','wsl','ps1','ps2','psp','n64','dc','xbox','x360','gc','retro','msp430'
if ($Only) {
    $Only = @($Only -split ',' | ForEach-Object { $_.Trim() } | Where-Object { $_ })
    $unknown = @($Only | Where-Object { $groups -notcontains $_ })
    if ($unknown) { Write-Host "unknown group: $($unknown -join ', '). Valid: $($groups -join ', ')" -ForegroundColor Red; exit 2 }
}
$env:WSL_UTF8 = '1'
$script:results = New-Object System.Collections.Generic.List[object]

function Want([string]$g) { -not $Only -or $Only -contains $g }

function Add-Result($Group, $Name, $Status, $Detail = '', $Fix = '') {
    $script:results.Add([pscustomobject]@{ Group = $Group; Name = $Name; Status = $Status; Detail = $Detail; Fix = $Fix })
    $color = @{ OK = 'Green'; WARN = 'Yellow'; FAIL = 'Red' }[$Status]
    Write-Host ('  [{0,-4}] {1,-22} {2}' -f $Status, $Name, $Detail) -ForegroundColor $color
    if ($Status -ne 'OK' -and $Fix) { Write-Host "         fix: $Fix" -ForegroundColor DarkGray }
}

function Section($t) { Write-Host "`n== $t ==" -ForegroundColor Cyan }

# Runs the tool, not just finds it: rustup leaves a proxy on PATH for a component that is not installed.
# -NoVersion is for a tool with no version switch; it is only looked up.
function Test-Tool($Group, $Name, $Fix, [switch]$Optional, [string[]]$VersionArgs = @('--version'), [switch]$NoVersion) {
    $bad = if ($Optional) { 'WARN' } else { 'FAIL' }
    $cmd = Get-Command $Name -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if (-not $cmd) { Add-Result $Group $Name $bad 'not on PATH' $Fix; return $false }
    if ($NoVersion) { Add-Result $Group $Name 'OK' $cmd.Source; return $true }
    $out = @(& $cmd.Source @VersionArgs 2>&1 | ForEach-Object { "$_".Trim() } | Where-Object { $_ })
    if ($LASTEXITCODE -ne 0) {
        Add-Result $Group $Name $bad "on PATH but exits ${LASTEXITCODE}: $($out | Select-Object -First 1)" $Fix
        return $false
    }
    # The LLVM tools print their name first and the version on a later line.
    $line = $out | Where-Object { $_ -match '\d+\.\d+' } | Select-Object -First 1
    if (-not $line) { $line = $out | Select-Object -First 1 }
    Add-Result $Group $Name 'OK' ($line -replace '\s*\(https?://[^)]*\)', '')
    return $true
}

$llvmFix = 'winget install LLVM.LLVM, then add C:\Program Files\LLVM\bin to PATH'

# ---------------------------------------------------------------- host / Rust
if (Want 'host') {
    Section 'Host + Rust (cargo build / cargo test)'
    $arch = $env:PROCESSOR_ARCHITECTURE
    if ($arch -eq 'AMD64') { Add-Result host 'host CPU' OK $arch }
    else { Add-Result host 'host CPU' WARN "$arch (CI and the oracles assume x86-64)" }

    if ($env:OS -ne 'Windows_NT') { Add-Result host 'OS' FAIL 'Windows ports only build and run on Windows' }

    $null = Test-Tool host git 'winget install Git.Git'
    if (Test-Tool host rustc 'winget install Rustlang.Rustup') {
        $toml = Join-Path $Repo 'Cargo.toml'
        $floor = $null
        if ((Test-Path $toml) -and "$(Select-String -Path $toml -Pattern '^rust-version')" -match '"(\d+\.\d+(\.\d+)?)"') { $floor = $Matches[1] }
        if ($floor -and "$(rustc --version)" -match 'rustc (\d+\.\d+\.\d+)' -and [version]$Matches[1] -lt [version]$floor) {
            Add-Result host "rust >= $floor" FAIL $Matches[1] 'rustup update stable'
        }
        $hostLine = rustc -vV | Select-String '^host:'
        if ("$hostLine" -match 'msvc') { Add-Result host 'rust ABI' OK "$hostLine" }
        else { Add-Result host 'rust ABI' FAIL "$hostLine" 'rustup default stable-x86_64-pc-windows-msvc' }
    }
    $null = Test-Tool host cargo 'winget install Rustlang.Rustup'
    $null = Test-Tool host rustfmt 'rustup component add rustfmt'
    $null = Test-Tool host cargo-clippy 'rustup component add clippy' -Optional

    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    $vs = $null
    if (Test-Path $vswhere) {
        $vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationVersion
    }
    if ($vs) { Add-Result host 'MSVC C++ tools' OK "$vs" }
    else { Add-Result host 'MSVC C++ tools' FAIL 'not found' 'Install VS Build Tools: "Desktop development with C++" + Windows SDK' }

    if (Test-Path (Join-Path $Repo 'Cargo.toml')) { Add-Result host 'repo' OK $Repo }
    else { Add-Result host 'repo' WARN "no Cargo.toml in $Repo" 'run from the checkout or pass -Repo <path>' }
}

# ---------------------------------------------------------------- Windows ports
if (Want 'windows') {
    Section 'Windows toolchain (ports, fixtures, oracles)'
    foreach ($t in 'clang','clang++','clang-cl','lld-link','llvm-objdump','llvm-readobj','llvm-symbolizer') {
        $null = Test-Tool windows $t $llvmFix
    }
    $null = Test-Tool windows llvm-rc $llvmFix -Optional -NoVersion
    foreach ($t in 'llvm-objcopy','llvm-strip','llvm-ar') { $null = Test-Tool windows $t $llvmFix -Optional }
    # LLDB loads the Python it was built for when it starts, and crashes without it.
    $lldb = (Get-Command lldb -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1).Source
    $lldbFix = $llvmFix
    if ($lldb) {
        $dll = 'python3.dll'
        # With its error on the way out as text: PowerShell 5.1 makes an error record of each line.
        if ("$(cmd /c "`"$lldb`" --version 2>&1")" -match "could not load '(python\d+\.dll)'") { $dll = $Matches[1] }
        if (-not (Get-Command $dll -CommandType Application -ErrorAction SilentlyContinue)) {
            $lldbFix = 'winget install Python.Python.3.13'
            $python = Get-Command python -CommandType Application -ErrorAction SilentlyContinue | Where-Object { $_.Source -notlike '*\WindowsApps\*' } | Select-Object -First 1
            $home3 = if ($python) { "$(& $python.Source -c 'import sys; print(sys.base_prefix)')" }
            if ($home3 -and (Test-Path (Join-Path $home3 $dll))) { $lldbFix = "Add to PATH: $home3" }
        }
    }
    $null = Test-Tool windows lldb $lldbFix -Optional
    $null = Test-Tool windows cmake 'winget install Kitware.CMake'
    $null = Test-Tool windows ninja 'winget install Ninja-build.Ninja' -Optional
    $null = Test-Tool windows clang-format $llvmFix -Optional
    $null = Test-Tool windows meson 'winget install mesonbuild.meson (pipeline meson builds)' -Optional
    # Not through -requires Microsoft.Component.MSBuild: an install can have MSBuild and not list it.
    $msbuildFix = 'Install VS Build Tools: "Desktop development with C++"'
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    $vsRoot = if (Test-Path $vswhere) { "$(& $vswhere -latest -products * -property installationPath)" }
    if ($vsRoot) {
        $msbuildBin = Join-Path $vsRoot 'MSBuild\Current\Bin'
        if (Test-Path (Join-Path $msbuildBin 'MSBuild.exe')) { $msbuildFix = "Add to PATH: $msbuildBin" }
    }
    $null = Test-Tool windows msbuild $msbuildFix -Optional -VersionArgs '-version','-nologo'
    if ($vsRoot) {
        # The toolset of the solutions `ras` writes; the compiler it runs is the LLVM of the PATH.
        # Only the newest v<number> counts: the older ones serve projects of older Visual Studios.
        $vc = Get-Item (Join-Path $vsRoot 'MSBuild\Microsoft\VC\v*') -ErrorAction SilentlyContinue | Sort-Object Name | Select-Object -Last 1
        if ($vc -and (Test-Path (Join-Path $vc.FullName 'Platforms\x64\PlatformToolsets\ClangCL'))) { Add-Result windows 'ClangCL toolset' OK $vc.Name }
        else { Add-Result windows 'ClangCL toolset' WARN 'missing (msbuild ports need it)' "Add the ClangCL toolset to: $vsRoot" }
    }

    $upx = (Get-Command upx -ErrorAction SilentlyContinue).Source
    if (-not $upx) {
        $upx = (Get-ChildItem "$env:LOCALAPPDATA\Microsoft\WinGet\Packages\UPX.UPX_*\*\upx.exe" -ErrorAction SilentlyContinue | Select-Object -First 1).FullName
    }
    if ($upx) {
        $v = "$(& $upx --version | Select-Object -First 1)"
        if ($v -match '5\.3\.0') { Add-Result windows upx OK $v }
        else { Add-Result windows upx WARN "$v (fixtures were packed with 5.3.0)" }
    } else { Add-Result windows upx WARN 'missing (only needed to repack fixtures)' 'winget install UPX.UPX --version 5.3.0' }
}

# ---------------------------------------------------------------- per-CPU compile checks
if (Want 'cpu') {
    Section 'Per-CPU: Windows clang'
    if (Get-Command clang -ErrorAction SilentlyContinue) {
        $tmp = Join-Path ([IO.Path]::GetTempPath()) "ra-envcheck-$PID"
        New-Item -ItemType Directory -Force $tmp | Out-Null
        $src = Join-Path $tmp 't.c'
        Set-Content $src 'int mainCRTStartup(void) { return 0; }' -Encoding Ascii

        # Full link: proves the Windows SDK libs for that CPU are there.
        foreach ($t in @(@('x86-64 PE','x86_64-pc-windows-msvc'), @('x86 PE','i686-pc-windows-msvc'), @('ARM64 PE','aarch64-pc-windows-msvc'))) {
            $out = & clang -target $t[1] -nostdlib -fuse-ld=lld $src -o (Join-Path $tmp "$($t[1]).exe") -lkernel32 '-Wl,/entry:mainCRTStartup' '-Wl,/subsystem:console' 2>&1
            if ($LASTEXITCODE -eq 0) { Add-Result cpu $t[0] OK 'compiles and links' }
            else { Add-Result cpu $t[0] FAIL "$($out | Select-Object -First 1)" 'add that architecture in the VS installer (MSVC tools + Windows SDK)' }
        }
        # Object only: proves the LLVM backend exists. MIPS and PowerPC are not here: the Windows LLVM
        # release has no such backends, and those fixtures are built by the clang of the wsl group.
        $targets = [ordered]@{
            'x86-64 ELF' = 'x86_64-linux-gnu';  'AArch64 ELF' = 'aarch64-linux-gnu'; 'Android AArch64' = 'aarch64-linux-android21'
            'ARM32/Thumb' = 'armv7-linux-gnueabihf'; 'Cortex-M' = 'thumbv7m-none-eabi'
            'RV64' = 'riscv64-unknown-elf';     'RV32' = 'riscv32-unknown-elf'
        }
        foreach ($k in $targets.Keys) {
            $out = & clang "--target=$($targets[$k])" -ffreestanding -c $src -o (Join-Path $tmp 't.o') 2>&1
            if ($LASTEXITCODE -eq 0) { Add-Result cpu $k OK $targets[$k] }
            else { Add-Result cpu $k WARN "$($out | Select-Object -First 1)" 'install the official LLVM release for Windows' }
        }
        Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
    } else { Add-Result cpu clang FAIL 'not on PATH' $llvmFix }
}

# ---------------------------------------------------------------- Java
if (Want 'java') {
    Section 'JVM fixtures (testdata/java/build.ps1)'
    $fix = 'winget install EclipseAdoptium.Temurin.25.JDK'
    $null = Test-Tool java java $fix -Optional -VersionArgs '-version'
    $javap = Test-Tool java javap $fix -Optional -VersionArgs '-version'
    if (Test-Tool java javac $fix -Optional -VersionArgs '-version') {
        $javacMajor = if ("$(javac -version 2>&1)" -match 'javac (\d+)') { [int]$Matches[1] }
        if ($javacMajor -and $javacMajor -lt 25) {
            Add-Result java 'JDK >= 25' WARN "found $javacMajor; build.ps1 targets releases up to 25" $fix
        }
        # Two JDKs on PATH: an older javap does not know the newer class files.
        if ($javap -and $javacMajor -and "$(javap -version 2>&1)" -match '(\d+)' -and [int]$Matches[1] -ne $javacMajor) {
            Add-Result java 'one JDK' WARN "javap is $($Matches[1]), javac is $javacMajor" "put one JDK's bin first on PATH; javap is $((Get-Command javap).Source)"
        }
    }
}

# ---------------------------------------------------------------- original Xbox
if (Want 'xbox') {
    Section 'Original Xbox'
    # The fixture is plain Windows clang + the XBE writer in cargo. No XDK, no WSL.
    if ((Get-Command clang -ErrorAction SilentlyContinue) -and (Get-Command cargo -ErrorAction SilentlyContinue)) {
        Add-Result xbox 'XBE fixture' OK 'clang + cargo present'
    } else { Add-Result xbox 'XBE fixture' FAIL 'needs clang and cargo' }
}

# ---------------------------------------------------------------- WSL / consoles
# Runs a bash script in the distro from a file, so no shell has to split a quoted script.
# -Interactive leaves the terminal to it (sudo's prompt, apt's output); otherwise its lines are returned.
function Invoke-WslScript([string]$Text, [string[]]$Arguments, [switch]$Interactive) {
    $sh = Join-Path ([IO.Path]::GetTempPath()) "ra-envcheck-$PID.sh"
    [IO.File]::WriteAllText($sh, ($Text -replace "`r", ''))
    try {
        $unix = "$(wsl -d $Distro -- wslpath -a ($sh -replace '\\', '/'))".Trim()
        # A login shell, as the fixture builds use.
        $wslArgs = @('-d', $Distro, '--', 'bash', '-l', $unix)
        $wslArgs += @($Arguments | Where-Object { $_ })
        if ($Interactive) { & wsl @wslArgs } else { & wsl @wslArgs 2>&1 }
    } finally { Remove-Item $sh -Force -ErrorAction SilentlyContinue }
}

# What the fixtures, the harness and the SDK builds need from apt.
$wslPackages = 'build-essential git cmake make ninja-build python3 clang lld llvm qemu-user-static csmith libcsmith-dev ' +
    'creduce curl wget ca-certificates xz-utils tar unzip autoconf automake libtool patch texinfo flex bison gettext ' +
    'libgsl-dev libgmp3-dev libmpfr-dev libmpc-dev zlib1g-dev autopoint pkg-config libusb-1.0-0-dev libreadline-dev ' +
    'libarchive-dev libgpgme-dev libssl-dev libpng-dev libjpeg-dev libelf-dev'

# Writes the SDK paths once, and has login shells load them.
$consolesScript = @'
config="$HOME/.config/rhipper/consoles.sh"
system=/etc/profile.d/consoles.sh
if [ -f "$config" ]; then echo "[repair] kept $config"
elif [ -f "$system" ] && ! grep -q rhipper/consoles.sh "$system"; then echo "[repair] kept $system"; exit 0
else
  mkdir -p "$(dirname "$config")" && cat > "$config" <<'EOF' || exit 1
# Rhipper console SDK environment. Edit paths if you installed SDKs elsewhere.
export PSN00BSDK=/opt/psn00bsdk
export PSN00BSDK_LIBS="$PSN00BSDK/lib/libpsn00b"
export PS2DEV=/usr/local/ps2dev
export PS2SDK="$PS2DEV/ps2sdk"
export PSPDEV="$HOME/pspdev"
export N64_INST=/opt/libdragon
export KOS_BASE=/opt/toolchains/dc/kos
export KOS_CC_BASE=/opt/toolchains/dc/sh-elf
export PATH="$PATH:$PSN00BSDK/bin:$PS2DEV/bin:$PS2DEV/ee/bin:$PS2DEV/iop/bin:$PS2DEV/dvp/bin:$PS2SDK/bin:$PSPDEV/bin:$N64_INST/bin:$KOS_CC_BASE/bin"
if [ -f "$KOS_BASE/environ.sh" ]; then . "$KOS_BASE/environ.sh"; fi
EOF
  echo "[repair] created $config"
fi

if grep -qs rhipper/consoles.sh "$HOME/.profile" "$HOME/.bash_profile" "$HOME/.bash_login" /etc/profile.d/*.sh; then exit 0; fi
[ -f "$system" ] && system=/etc/profile.d/rhipper-consoles.sh
echo "[repair] loading it from $system"
echo 'if [ -f "$HOME/.config/rhipper/consoles.sh" ]; then . "$HOME/.config/rhipper/consoles.sh"; fi' | sudo tee "$system" >/dev/null
'@

$packagesScript = 'sudo apt-get update && sudo apt-get install -y "$@"'

# Runs the picked WSL repairs in one session, so sudo's password is asked for once and stays good until
# the last step that needs it. Arguments: the plan, one "id|sudo or -|needs|script|arguments" a line,
# and the file that gets "id exit-code" for each step.
$wslRunner = @'
plan=$1 out=$2 keep="" failed=" " may_sudo=yes
set -f
drop() { [ -z "$keep" ] || { kill "$keep" 2>/dev/null; keep=""; sudo -k; }; }
trap drop EXIT
if grep -q '^[^|]*|sudo|' "$plan"; then
  printf '\nThese repairs need sudo; it asks once for all of them.\n'
  if sudo -v; then (while sleep 50; do sudo -n -v || exit; done) </dev/null >/dev/null 2>&1 & keep=$!
  else may_sudo=no; fi
fi
while IFS='|' read -r id sudo needs script args <&3; do
  printf '\n== Repair: %s ==\n' "$id"
  code=0
  for n in ${needs//,/ }; do case "$failed" in *" $n "*) echo "  skipped: $n failed"; code=1 ;; esac; done
  if [ "$sudo" = sudo ] && [ $may_sudo = no ]; then echo "  skipped: no sudo"; code=1; fi
  [ "$sudo" = sudo ] || drop
  if [ $code = 0 ]; then bash -l "$script" $args 3<&-; code=$?; fi
  if [ $code = 0 ]; then echo "  $id: done"; else echo "  $id: FAILED (exit $code)"; failed="$failed$id "; fi
  echo "$id $code" >> "$out"
done 3< "$plan"
'@

# The SDK versions the committed fixtures of testdata/ are built with; another one gives other bytes.
# A 40-digit one is a commit. Move one only together with its fixtures. ps2dev also publishes a daily
# build under "latest": it is overwritten every day, so nothing built with it can be built again.
$fixtureSdk = @{
    ps1 = 'v0.24'
    ps2 = 'v2.0.0'
    psp = 'v20261203'
    n64 = 'e356bf3f56f7afbf7e5246329562f145965cfdfc'
    dc  = '06c34108e124cef903dc05419463dbcc386196e9'
}
function Get-FixtureVersion([string]$Sdk) { "$($fixtureSdk[$Sdk])" -replace '^([0-9a-f]{7})[0-9a-f]{33}$', '$1' }
# Of libdragon only the commit is compared: its compiler package has no versions to choose from.
function Test-FixtureVersion([string]$Sdk, [string]$Have) { ($Have -replace '^\d+\+', '') -eq (Get-FixtureVersion $Sdk) }

# What the probe found out for the repairs: the missing packages, whether consoles.sh is set up, and
# per SDK whether it is there and which version console-sdk.sh recorded.
$wslState = $null
$wslGroups = 'wsl','ps1','ps2','psp','n64','dc','x360','gc','retro','msp430'
if (-not $Only -or ($Only | Where-Object { $wslGroups -contains $_ })) {
    Section "WSL ($Distro) + console SDKs"
    $distros = @()
    if (Get-Command wsl -ErrorAction SilentlyContinue) { $distros = @(wsl -l -q 2>$null | ForEach-Object { ($_ -replace "`0", '').Trim() }) }

    if ($distros -notcontains $Distro) {
        Add-Result wsl $Distro FAIL 'distro not installed' "wsl --install -d $Distro"
    } else {
        Add-Result wsl $Distro OK 'installed'
        $probe = @'
want() { case ",${only:-$1}," in *",$1,"*) true;; *) false;; esac; }
only="${1:-}"
CONFIG="$HOME/.config/rhipper/consoles.sh"
if [ -f "$CONFIG" ]; then . "$CONFIG" >/dev/null 2>&1
elif [ -f /etc/profile.d/consoles.sh ]; then . /etc/profile.d/consoles.sh >/dev/null 2>&1
fi
# Where the SDKs go when nothing says otherwise, so a missing one is named by its real path.
# The same defaults as tools/console-sdk.sh.
: "${PSN00BSDK:=/opt/psn00bsdk}" "${PS2DEV:=/usr/local/ps2dev}" "${PSPDEV:=$HOME/pspdev}"
: "${PS2SDK:=$PS2DEV/ps2sdk}" "${N64_INST:=/opt/libdragon}"
: "${KOS_BASE:=/opt/toolchains/dc/kos}" "${KOS_CC_BASE:=/opt/toolchains/dc/sh-elf}"
: "${RETRODEV:=$HOME/retrodev}"
r() { printf '%s|%s|%s|%s|%s\n' "$1" "$2" "$3" "$4" "$5"; }
tool() { # group name fix [severity]
  if p=$(command -v "$2"); then r "$1" "$2" OK "$p" ""; else r "$1" "$2" "${4:-FAIL}" "not found" "$3"; fi; }
file() { # group label path fix
  if [ -e "$3" ]; then r "$1" "$2" OK "$3" ""; else r "$1" "$2" FAIL "missing: ${3:-unset}" "$4"; fi; }

loaded() { grep -qs 'rhipper/consoles.sh' "$HOME/.profile" "$HOME/.bash_profile" "$HOME/.bash_login" /etc/profile.d/*.sh; }
if [ -f "$CONFIG" ]; then if loaded; then consoles=ok; else consoles=unloaded; fi
elif [ -f /etc/profile.d/consoles.sh ] && ! grep -q 'rhipper/consoles.sh' /etc/profile.d/consoles.sh; then consoles=ok; CONFIG=/etc/profile.d/consoles.sh
else consoles=missing; fi
r state consoles "$consoles" "" ""
r state packages "$(for p in __PACKAGES__; do dpkg-query -W -f='${Status}' "$p" 2>/dev/null | grep -q 'install ok installed' || printf '%s ' "$p"; done)" "" ""
sdk() { # group, then the files a whole install has
  want "$1" || return 0
  local g=$1 have=present f; shift
  for f; do [ -e "$f" ] || have=missing; done
  r state "$g" "$have" "$(cat "$HOME/.config/rhipper/sdks/$g" 2>/dev/null)" ""; }
sdk ps1 "$PSN00BSDK/bin/mipsel-none-elf-gcc" "$PSN00BSDK/bin/elf2x" "$PSN00BSDK/lib/libpsn00b/cmake/sdk.cmake"
sdk ps2 "$PS2DEV/ee/bin/mips64r5900el-ps2-elf-gcc" "$PS2SDK/samples/Makefile.eeglobal"
sdk psp "$PSPDEV/bin/psp-gcc" "$PSPDEV/bin/psp-config"
sdk n64 "$N64_INST/bin/mips64-elf-gcc" "$N64_INST/include/n64.mk"
sdk dc "$KOS_CC_BASE/bin/sh-elf-gcc" "$KOS_BASE/environ.sh" "$KOS_BASE/lib/dreamcast/libkallisti.a"
sdk x360 /usr/local/xenon/bin/xenon-gcc /usr/local/xenon/usr/lib/libxenon.a /opt/libxenon
sdk retro "$RETRODEV/bin/cc65" "$RETRODEV/bin/sdcc" "$RETRODEV/bin/arm-none-eabi-gcc" "$RETRODEV/bin/m68k-linux-gnu-gcc-13"

apt="sudo apt-get install -y"
if want wsl; then
case $consoles in
  ok) r wsl consoles.sh OK "$CONFIG" "" ;;
  unloaded) r wsl consoles.sh WARN "$CONFIG is not loaded by the login shell the fixture builds use" "the 'consoles' repair" ;;
  *) r wsl consoles.sh WARN missing "the 'consoles' repair" ;;
esac

for pkg in qemu-user-static clang lld llvm csmith libcsmith-dev creduce; do
  if dpkg-query -W -f='${Status}' "$pkg" 2>/dev/null | grep -q 'install ok installed'; then r wsl "$pkg" OK installed ""
  else r wsl "$pkg" FAIL missing "$apt $pkg (or tools/wsl-prereqs.sh --install)"; fi
done
for t in make cmake ninja python3; do tool wsl "$t" "$apt $t"; done
tool wsl ld.lld "$apt lld"
for t in qemu-arm-static qemu-aarch64-static qemu-mips-static qemu-mipsel-static qemu-mips64el-static \
         qemu-ppc-static qemu-ppc64-static qemu-sh4-static qemu-sh4eb-static qemu-riscv64-static qemu-riscv32-static; do
  tool wsl "$t" "$apt qemu-user-static"
done

o=$(mktemp)
for t in mips mipsel powerpc powerpc64 riscv64 riscv32 msp430 armv7-linux-gnueabihf aarch64-linux-gnu; do
  if echo 'int f(void){return 0;}' | clang --target=$t -ffreestanding -c -x c - -o "$o" 2>/dev/null; then r wsl "clang $t" OK "backend ok" ""
  else r wsl "clang $t" FAIL "no backend" "$apt clang llvm"; fi
done
rm -f "$o"
fi

if want ps1; then
tool ps1 mipsel-none-elf-gcc "Install a PSn00bSDK release: https://github.com/Lameguy64/PSn00bSDK/releases; extract to $PSN00BSDK"
tool ps1 elf2x "Ensure $PSN00BSDK/bin is on PATH; elf2x ships with PSn00bSDK"
file ps1 sdk.cmake "$PSN00BSDK/lib/libpsn00b/cmake/sdk.cmake" "Install PSn00bSDK; official guide: https://github.com/Lameguy64/PSn00bSDK/blob/master/doc/installation.md"
fi

if want ps2; then
file ps2 PS2DEV "$PS2DEV" "Install upstream prebuilt environment: https://github.com/ps2dev/ps2dev/releases; extract to /usr/local/ps2dev"
file ps2 "PS2SDK makefiles" "$PS2SDK/samples/Makefile.eeglobal" "Set PS2SDK=$PS2DEV/ps2sdk; verify samples/Makefile.eeglobal exists"
tool ps2 mips64r5900el-ps2-elf-gcc "Install ps2dev release and add PS2DEV/bin, ee/bin, iop/bin and dvp/bin to PATH"
tool ps2 dvp-as "Add PS2DEV/dvp/bin to PATH (optional; required only for VU1 assembly)" WARN
fi

if want psp; then
file psp PSPDEV "$PSPDEV" "Install official PSPDEV release: https://github.com/pspdev/pspdev/releases; extract to $HOME/pspdev"
tool psp psp-gcc "Install the complete PSPDEV environment, not only the Allegrex compiler"
tool psp psp-config "Add PSPDEV/bin to PATH"
fi

if want n64; then
file n64 "libdragon n64.mk" "$N64_INST/include/n64.mk" "Install libdragon toolchain: https://github.com/DragonMinded/libdragon; set N64_INST to its toolchain root"
tool n64 mips64-elf-gcc "Install libdragon toolchain and add N64_INST/bin to PATH"
fi

if want dc; then
file dc "KOS Makefile.rules" "$KOS_BASE/Makefile.rules" "Install KallistiOS and its sh-elf toolchain: https://github.com/KallistiOS/KallistiOS; set KOS_BASE"
file dc "KOS environ.sh" "$KOS_BASE/environ.sh" "Use the environ.sh supplied/generated by the KallistiOS setup and source it from consoles.sh"
file dc "sh-elf-gcc (sh4)" "$KOS_CC_BASE/bin/sh-elf-gcc" "Build the KOS dc-chain SH4 toolchain and set KOS_CC_BASE to its install prefix"
tool dc kos-cc "Source KOS_BASE/environ.sh from consoles.sh after the toolchain is installed"
fi

if want x360; then
file x360 xenon-gcc /usr/local/xenon/bin/xenon-gcc "Install/build the community libxenon toolchain; verify xenon-gcc at /usr/local/xenon/bin"
file x360 "libxenon source" /opt/libxenon "Clone the matching libxenon source to /opt/libxenon and initialize submodules"
fi

if want gc; then for t in clang qemu-ppc-static qemu-ppc64-static python3; do tool gc "$t" "$apt clang qemu-user-static python3"; done; fi
if want retro; then
file retro "cc65 (6502, 65816)" "$RETRODEV/bin/cc65" "the 'retro' repair"
file retro "sdcc (Z80, SM83)" "$RETRODEV/bin/sdcc" "the 'retro' repair"
file retro "arm-none-eabi-gcc" "$RETRODEV/bin/arm-none-eabi-gcc" "the 'retro' repair"
file retro "m68k gcc" "$RETRODEV/bin/m68k-linux-gnu-gcc-13" "the 'retro' repair"
fi
if want msp430; then for t in clang ld.lld llvm-objdump; do tool msp430 "$t" "$apt clang lld llvm"; done; fi
r probe end OK "" ""
'@
        $rows = @(Invoke-WslScript ($probe -replace '__PACKAGES__', $wslPackages) ($Only -join ',') | ForEach-Object { , "$_".Split('|') } | Where-Object { $_.Count -eq 5 })
        # The last row says the probe ran to its end; without it a group could pass on half its checks.
        if (-not ($rows | Where-Object { $_[0] -eq 'probe' })) { Add-Result wsl 'probe' FAIL 'the WSL probe did not finish' "run: wsl -d $Distro" }
        else { $wslState = @{} }
        $last = ''
        foreach ($p in $rows) {
            if ($p[0] -eq 'probe') { continue }
            if ($p[0] -eq 'state') { if ($wslState) { $wslState[$p[1]] = @{ Value = $p[2].Trim(); Version = $p[3].Trim() } }; continue }
            if ($p[0] -ne $last) { Write-Host "  -- $($p[0])" -ForegroundColor Cyan; $last = $p[0] }
            Add-Result $p[0] $p[1] $p[2] $p[3] $p[4]
        }
        $present = @('ps1','ps2','psp','n64','dc' | Where-Object { $wslState -and $wslState[$_].Value -eq 'present' })
        if ($present) { Write-Host '  -- SDK versions against the fixtures' -ForegroundColor Cyan }
        foreach ($g in $present) {
            $have = $wslState[$g].Version
            if (Test-FixtureVersion $g $have) { Add-Result $g "$g version" OK "$have, as the fixtures" }
            else {
                if (-not $have) { $have = 'an unknown version' }
                Add-Result $g "$g version" WARN "$have, but the fixtures were built with $(Get-FixtureVersion $g): do not rebuild them" "the '$g' repair"
            }
        }
    }
}

# ---------------------------------------------------------------- optional build + ras doctor
if ($Build) {
    Section 'cargo build + ras doctor'
    Push-Location $Repo
    $oldJobs = $env:CARGO_BUILD_JOBS
    if (-not $oldJobs) { $env:CARGO_BUILD_JOBS = '6' }
    cargo build --workspace --locked
    if ($LASTEXITCODE -eq 0) {
        Add-Result build 'cargo build' OK
        foreach ($lang in 'c','rust') {
            & .\target\debug\ras.exe doctor --lang $lang
            if ($LASTEXITCODE -eq 0) { Add-Result build "ras doctor $lang" OK }
            else { Add-Result build "ras doctor $lang" FAIL 'see output above' }
        }
    } else { Add-Result build 'cargo build' FAIL 'see output above' }
    $env:CARGO_BUILD_JOBS = $oldJobs
    Pop-Location
}

# ---------------------------------------------------------------- repairs
# Every repair is collected first and listed; only the picked ones run, in the order of this list.
$script:repairs = New-Object System.Collections.Generic.List[object]
function Add-Repair([string]$Id, [string]$Title, [scriptblock]$Action, [string[]]$Arguments = @(), [string[]]$Needs = @(), [switch]$Update) {
    if ($script:repairs | Where-Object { $_.Id -eq $Id }) { return }
    $script:repairs.Add([pscustomobject]@{ Id = $Id; Title = $Title; Action = $Action; Arguments = $Arguments; Needs = $Needs; Update = [bool]$Update; Script = ''; Sudo = $false })
}
# One that is a bash script; $wslRunner runs those.
function Add-WslRepair([string]$Id, [string]$Title, [string]$Script, [string[]]$Arguments = @(), [string[]]$Needs = @(), [switch]$Sudo, [switch]$Update) {
    Add-Repair $Id $Title $null $Arguments $Needs -Update:$Update
    $r = $script:repairs[$script:repairs.Count - 1]
    $r.Script = $Script; $r.Sudo = [bool]$Sudo
}

# Through the registry: [Environment] would write the expanded form of every %variable% back.
function Add-UserPath([string]$Folder) {
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
    $path = "$($key.GetValue('Path', '', 'DoNotExpandEnvironmentNames'))"
    if (($path -split ';') -notcontains $Folder) { $key.SetValue('Path', ($path.TrimEnd(';') + ";$Folder").TrimStart(';'), 'ExpandString') }
    $key.Close()
    $global:LASTEXITCODE = 0
}
$llvmBin = Join-Path $env:ProgramFiles 'LLVM\bin'
function Install-Llvm {
    if (-not (Test-Path (Join-Path $llvmBin 'clang.exe'))) {
        winget install --id LLVM.LLVM -e --accept-source-agreements --accept-package-agreements
        if ($LASTEXITCODE -ne 0) { return }
    }
    Add-UserPath $llvmBin
}

# The release of an SDK to install: the one named by $Pin, else the newest. Throws when GitHub does not answer.
function Get-Github([string]$Path) {
    Invoke-RestMethod "https://api.github.com/repos/$Path" -UserAgent 'check-env' -TimeoutSec 15 -ErrorAction Stop
}
function Get-SdkRelease([string]$Sdk, [string]$Pin) {
    # Not a release: packages of the distro, as console-sdk.sh lists them. The number goes up with that list.
    if ($Sdk -eq 'retro') {
        return @{ Url = '-'; Sha = '-'; Ref = '-'; Version = 'ubuntu-24.04-1'; How = 'Ubuntu packages, about 90 MB, unpacked into the home folder' }
    }
    $repo, $tag, $file = switch ($Sdk) {
        ps1 { 'Lameguy64/PSn00bSDK', 'latest', 'PSn00bSDK-*-Linux.zip' }
        ps2 { 'ps2dev/ps2dev', 'latest', 'ps2dev-ubuntu-latest.tar.gz' }
        psp { 'pspdev/pspdev', 'latest', 'pspdev-ubuntu-latest-x86_64.tar.gz' }
        n64 { 'DragonMinded/libdragon', 'tags/toolchain-continuous-prerelease', 'gcc-toolchain-mips64-x86_64.deb' }
        dc { 'KallistiOS/KallistiOS', $null, $null }
        x360 { 'Free60Project/libxenon', $null, $null }
    }
    if ($Pin -and $tag -eq 'latest') { $tag = "tags/$Pin" }
    $r = @{ Url = '-'; Sha = '-'; Ref = '-'; How = '' }
    if ($file) {
        $release = Get-Github "$repo/releases/$tag"
        $asset = $release.assets | Where-Object { $_.name -like $file } | Select-Object -First 1
        if (-not $asset) { throw "$repo has no $file in its release" }
        $r.Version = $release.tag_name
        $r.Url = $asset.browser_download_url
        if ("$($asset.digest)" -match '^sha256:([0-9a-f]{64})$') { $r.Sha = $Matches[1] }
        $r.How = "$([int]($asset.size / 1MB)) MB download" + $(if ($r.Sha -eq '-') { ', no published checksum' })
    }
    switch ($Sdk) {
        n64 {
            $r.Ref = if ($Pin) { $Pin } else { (Get-Github "$repo/commits/trunk").sha }
            # Not a cast to a date: PowerShell versions differ on whether the JSON gives a string.
            $r.Version = '{0:yyyyMMdd}+{1}' -f ([datetime]$asset.updated_at).ToUniversalTime(), $r.Ref.Substring(0, 7)
            $r.How += ', then builds libdragon'
        }
        dc {
            $r.Ref = if ($Pin) { $Pin } else { (Get-Github "$repo/commits/master").sha }
            $r.Version = $r.Ref.Substring(0, 7)
            $r.How = 'built from source, with GCC when its version differs: slow'
        }
        x360 {
            $r.Ref = (Get-Github "$repo/commits/master").sha
            $r.Version = $r.Ref.Substring(0, 7)
            $r.How = 'built from source'
        }
    }
    $r
}

$winget = { param($a) winget @a --accept-source-agreements --accept-package-agreements }
$run = { param($a) $exe, $rest = $a; & $exe @rest }

# Windows: the failed checks name their own fix.
foreach ($f in $script:results | Where-Object { $_.Status -ne 'OK' }) {
    switch -Regex ($f.Fix) {
        'LLVM\.LLVM' { Add-Repair llvm 'Install LLVM and put it on your PATH' { Install-Llvm }; break }
        '^winget install (\S+)(?: --version (\S+))?' {
            $a = @('install', '--id', $Matches[1], '-e')
            if ($Matches[2]) { $a += '--version', $Matches[2] }
            Add-Repair ($Matches[1] -split '\.')[1].ToLower() "Install $($Matches[1]) with winget" $winget $a
            break
        }
        '^Add to PATH: (.+)$' { Add-Repair "$($f.Name)-path" "Put $($Matches[1]) on your PATH" { param($a) Add-UserPath $a[0] } @($Matches[1]); break }
        '^Add the ClangCL toolset to: (.+)$' {
            Add-Repair clangcl 'Add the ClangCL toolset to Visual Studio (large download; close Visual Studio first; asks for permission)' {
                param($a)
                $setup = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\setup.exe'
                $p = Start-Process $setup -Verb RunAs -PassThru -Wait -ErrorAction Stop -ArgumentList ("modify --installPath `"$($a[0])`" " +
                    '--add Microsoft.VisualStudio.Component.VC.Llvm.Clang --add Microsoft.VisualStudio.Component.VC.Llvm.ClangToolset --passive --norestart')
                # 3010 is done, with a restart wanted.
                $global:LASTEXITCODE = if ($p.ExitCode -eq 3010) { 0 } else { $p.ExitCode }
            } @($Matches[1])
            break
        }
        '^rustup ' { Add-Repair ($f.Name -replace '[^\w]+', '-') "Run: $($f.Fix)" $run ($f.Fix -split ' '); break }
        '^Install VS Build Tools' {
            Add-Repair vsbuildtools 'Install the Visual Studio C++ Build Tools and Windows SDK (several GB)' $winget `
                @('install', '--id', 'Microsoft.VisualStudio.2022.BuildTools', '-e', '--override', '--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended')
            break
        }
        '^wsl --install' { Add-Repair distro "Install $Distro in WSL (asks for a user name and password; may need a restart)" $run ($f.Fix -split ' '); break }
    }
}

if (-not $Offline -and ((Want 'host') -or (Want 'windows') -or (Want 'java'))) {
    Section 'Looking for updates: Windows tools'
    if ((Want 'host') -and (Get-Command rustup -ErrorAction SilentlyContinue)) {
        $m = [regex]::Match((rustup check 2>$null | Select-String '^stable' | Out-String), '(?i)update available\s*:\s*(.+?) -> (.+)')
        # rustup also says so when only a component changed; the versions are then the same.
        if ($m.Success -and $m.Groups[1].Value.Trim() -ne $m.Groups[2].Value.Trim()) {
            Add-Result host 'rust release' WARN "$($m.Groups[1].Value.Trim()), newest is $($m.Groups[2].Value.Trim())" "the 'rust-update' repair"
            Add-Repair rust-update "Rust $($m.Groups[1].Value.Trim()) -> $($m.Groups[2].Value.Trim())" $run @('rustup', 'update', 'stable') -Update
        }
    }
    if (Get-Command winget -ErrorAction SilentlyContinue) {
        # UPX is left out: the fixtures were packed with 5.3.0.
        $listed = @(winget list --upgrade-available --accept-source-agreements --disable-interactivity 2>$null)
        $tools = [ordered]@{ 'Git.Git' = 'host'; 'LLVM.LLVM' = 'windows'; 'Kitware.CMake' = 'windows'; 'Ninja-build.Ninja' = 'windows'; 'mesonbuild.meson' = 'windows'; 'EclipseAdoptium.Temurin.25.JDK' = 'java' }
        foreach ($id in $tools.Keys | Where-Object { Want $tools[$_] }) {
            foreach ($line in $listed) {
                if ($line -match "\s$([regex]::Escape($id))\s+(\S+)\s+(\S+)\s+winget") {
                    $name = ($id -split '\.')[1].ToLower()
                    Add-Result $tools[$id] "$name release" WARN "$($Matches[1]), newest is $($Matches[2])" "the '$name-update' repair"
                    Add-Repair "$name-update" "$id $($Matches[1]) -> $($Matches[2])" $winget @('upgrade', '--id', $id, '-e') -Update
                }
            }
        }
    }
}

# WSL: the packages first, then the paths, then the SDKs that need both.
if ($wslState) {
    $sdks = [ordered]@{ ps1 = 'PlayStation: PSn00bSDK'; ps2 = 'PlayStation 2: ps2dev'; psp = 'PSP: pspdev'; n64 = 'Nintendo 64: libdragon'; dc = 'Dreamcast: KallistiOS'; x360 = 'Xbox 360: libxenon'; retro = '8/16-bit consoles and handhelds: cc65, SDCC, ARM and 68000 GCC' }
    $needs = @()
    if ($wslState.packages.Value) {
        $a = @($wslState.packages.Value -split '\s+')
        Add-WslRepair packages "Install $($a.Count) WSL packages: $($a -join ' ')" $packagesScript $a -Sudo
        $needs += 'packages'
    }
    if ($wslState.consoles.Value -ne 'ok') {
        Add-WslRepair consoles 'Write the SDK paths to consoles.sh and load them in WSL login shells' $consolesScript -Sudo
        $needs += 'consoles'
    }
    $wanted = @($sdks.Keys | Where-Object { $wslState.ContainsKey($_) })
    if ($wanted -and $Offline) { Write-Host "`nOffline: SDK installs and updates are not listed." -ForegroundColor Yellow }
    elseif ($wanted) {
        Section 'Looking for releases: console SDKs'
        [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
        $install = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'tools\console-sdk.sh'))
        foreach ($g in $wanted) {
            $missing = $wslState[$g].Value -ne 'present'
            $old = $wslState[$g].Version
            # An SDK with fixtures is only ever moved to their version; a newer one is a warning.
            $pinned = $fixtureSdk.ContainsKey($g)
            $settled = $pinned -and -not $missing -and (Test-FixtureVersion $g $old)
            $pin = if ($pinned -and -not $settled) { $fixtureSdk[$g] }
            try { $new = Get-SdkRelease $g $pin } catch { Add-Result $g "$g release" WARN "could not be looked up: $($_.Exception.Message)"; continue }
            if (-not $old) { $old = 'unknown version' }
            $a = @($g, $new.Version, $new.Url, $new.Sha, $new.Ref)
            # These go to folders of root, or (dc, x360) make theirs under one the first time.
            $sudo = $missing -and $g -notin 'psp','retro' -or $g -in 'ps1','ps2','n64'
            if ($missing) {
                $how = if ($g -eq 'x360') { "$($new.How), compiles GCC: slow" } else { $new.How }
                Write-Host "  $g  not installed, $(if ($pinned) { 'the fixtures use' } else { 'newest is' }) $($new.Version)"
                Add-WslRepair $g "Install $($sdks[$g]) $($new.Version) ($how)" $install $a $needs -Sudo:$sudo
            } elseif ($old -eq $new.Version) { Add-Result $g "$g release" OK "$old is the newest" }
            elseif ($settled) {
                Add-Result $g "$g release" WARN "$old, as the fixtures; newest is $($new.Version)" "move `$fixtureSdk in check-env.ps1 to it, run the '$g' repair and rebuild the fixtures, all together"
            } else {
                # Not the fixtures' version is a warning already, from the check above.
                if ($pinned) { Write-Host "  $g  $old, the fixtures use $($new.Version)" }
                else { Add-Result $g "$g release" WARN "$old, newest is $($new.Version)" "the '$g' repair" }
                Add-WslRepair $g "$($sdks[$g]) $old -> $($new.Version) ($($new.How))" $install $a $needs -Sudo:$sudo -Update:(-not $pinned)
            }
        }
    }
}

# Turns "1,3-4", ids, "all" (what is missing) or "updates" into repairs; $null when a word is none of them.
function Select-Repair([string]$Text) {
    $ids = @()
    foreach ($word in $Text -split '[,\s]+' | Where-Object { $_ }) {
        if ($word -eq 'none') { continue }
        elseif ($word -eq 'all') { $ids += $script:repairs | Where-Object { -not $_.Update } | ForEach-Object Id }
        elseif ($word -eq 'updates') { $ids += $script:repairs | Where-Object Update | ForEach-Object Id }
        elseif ($script:repairs | Where-Object { $_.Id -eq $word }) { $ids += $word }
        elseif ($word -match '^(\d{1,3})(?:-(\d{1,3}))?$') {
            $from = [int]$Matches[1]; $to = if ($Matches[2]) { [int]$Matches[2] } else { $from }
            if ($from -lt 1 -or $to -gt $script:repairs.Count -or $from -gt $to) { Write-Host "no repair $word" -ForegroundColor Red; return $null }
            $ids += $script:repairs[($from - 1)..($to - 1)] | ForEach-Object Id
        }
        else { Write-Host "no repair '$word' is needed or known" -ForegroundColor Red; return $null }
    }
    $ids += $script:repairs | Where-Object { $ids -contains $_.Id } | ForEach-Object { $_.Needs }
    , @($script:repairs | Where-Object { $ids -contains $_.Id })
}

# ---------------------------------------------------------------- summary
# After the lookups, so a newer version counts as the warning it is.
Section 'Summary'
$script:results | Group-Object Group | ForEach-Object {
    $f = @($_.Group | Where-Object Status -eq 'FAIL').Count
    $w = @($_.Group | Where-Object Status -eq 'WARN').Count
    $state = if ($f) { 'NOT READY' } elseif ($w) { 'ready, with warnings' } else { 'ready' }
    $color = if ($f) { 'Red' } elseif ($w) { 'Yellow' } else { 'Green' }
    Write-Host ('  {0,-8} {1,-22} {2} fail, {3} warn' -f $_.Name, $state, $f, $w) -ForegroundColor $color
}
$exitCode = if ($script:results | Where-Object Status -eq 'FAIL') { 1 } else { 0 }

Section 'Repairs'
if (-not $script:repairs.Count) { Write-Host '  nothing to repair or update that this script can do'; exit $exitCode }
# What is missing goes before the updates, so the numbers run on.
$script:repairs = [Collections.Generic.List[object]]@(@($script:repairs | Where-Object { -not $_.Update }) + @($script:repairs | Where-Object Update))
foreach ($kind in $false, $true) {
    $some = @($script:repairs | Where-Object { $_.Update -eq $kind })
    if (-not $some) { continue }
    Write-Host $(if ($kind) { '  Updates (a fixture rebuilt with a new version may differ in its bytes)' } else { '  Missing, or not the version the fixtures need' }) -ForegroundColor Cyan
    foreach ($r in $some) {
        $n = $script:repairs.IndexOf($r) + 1
        Write-Host ('  {0,3}. {1,-14} {2}' -f $n, $r.Id, $r.Title)
        if ($r.Needs) { Write-Host "                      also runs: $($r.Needs -join ', ')" -ForegroundColor DarkGray }
    }
}

$picked = @()
if ($Repair) {
    $picked = Select-Repair ($Repair -join ',')
    if ($null -eq $picked) { exit 2 }
} elseif (-not $ReportOnly -and [Environment]::UserInteractive -and -not [Console]::IsInputRedirected) {
    do {
        try { $answer = Read-Host "`nRun which? Numbers (1,3-4), names, all (missing), updates, or Enter for none" } catch { $answer = '' }
        $picked = Select-Repair $answer
    } while ($null -eq $picked)
} else { Write-Host "`n  To run some: .\check-env.ps1 -Repair <names>, or -Repair all, or -Repair updates" }
if (-not $picked) { exit $exitCode }

$failed = @()
foreach ($r in $picked | Where-Object { -not $_.Script }) {
    Section "Repair: $($r.Id)"
    $global:LASTEXITCODE = 0
    $ok = $true
    try { & $r.Action $r.Arguments } catch { Write-Host "  $($_.Exception.Message)" -ForegroundColor Red; $ok = $false }
    if ($ok -and $LASTEXITCODE -eq 0) { Write-Host "  $($r.Id): done" -ForegroundColor Green }
    else { Write-Host "  $($r.Id): FAILED (exit $LASTEXITCODE)" -ForegroundColor Red; $failed += $r.Id }
}

# The ones with sudo go first, so it can be given up before the rest; what others need is among them.
$inWsl = @(@($picked | Where-Object { $_.Script -and $_.Sudo }) + @($picked | Where-Object { $_.Script -and -not $_.Sudo }))
if ($inWsl) {
    $dir = Join-Path ([IO.Path]::GetTempPath()) "ra-repair-$PID"
    $null = New-Item -ItemType Directory -Force $dir
    try {
        $unix = "$(wsl -d $Distro -- wslpath -a ($dir -replace '\\', '/'))".Trim()
        $plan = foreach ($r in $inWsl) {
            [IO.File]::WriteAllText("$dir\$($r.Id).sh", ($r.Script -replace "`r", ''))
            "$($r.Id)|$(if ($r.Sudo) { 'sudo' } else { '-' })|$($r.Needs -join ',')|$unix/$($r.Id).sh|$($r.Arguments -join ' ')"
        }
        [IO.File]::WriteAllText("$dir\plan", (($plan -join "`n") + "`n"))
        Invoke-WslScript $wslRunner @("$unix/plan", "$unix/result") -Interactive
        $passed = @(Get-Content "$dir\result" -ErrorAction SilentlyContinue | Where-Object { $_ -match ' 0$' } | ForEach-Object { ($_ -split ' ')[0] })
        # A step with no line did not run to its end.
        $failed += @($inWsl | Where-Object { $passed -notcontains $_.Id } | ForEach-Object Id)
    } finally { Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue }
}

# An installer changes the PATH of new processes only, so take it over before checking again.
$env:Path = (@([Environment]::GetEnvironmentVariable('Path', 'Machine'), [Environment]::GetEnvironmentVariable('Path', 'User'), $env:Path) | Where-Object { $_ }) -join ';'
Section 'Checking again'
$again = @{ Distro = $Distro; Repo = $Repo; ReportOnly = $true; Offline = $Offline }
if ($Only) { $again.Only = $Only }
& $PSCommandPath @again
$code = $LASTEXITCODE
Write-Host "`nRepairs: $($picked.Count - $failed.Count) done, $($failed.Count) failed$(if ($failed) { ': ' + ($failed -join ', ') })" -ForegroundColor $(if ($failed) { 'Red' } else { 'Green' })
if ($failed -or ($script:results | Where-Object { $_.Group -eq 'build' -and $_.Status -eq 'FAIL' })) { $code = 1 }
exit $code
