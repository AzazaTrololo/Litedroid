# Installs or removes the virtual network adapters of litedroid. Started by
# `litedroid adapters`, but works alone, too. Windows asks for the rights of an
# administrator; everything before that runs without them.
#
# Each adapter is the Wi-Fi router of one phone: Windows has the address
# 192.168.<80 + number>.1 there (80 for number 8) and translates addresses for the phones, but
# leaves their connections as they are.
param(
    [Parameter(Mandatory)][ValidateSet('install', 'remove')][string]$Action,
    # The unpacked driver; given to the part that runs as administrator.
    [string]$Files,
    # How many there should be afterwards. As many phones can run at once.
    [ValidateRange(1, 15)][int]$Count = 8
)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8
# tap-windows6 9.27.0 from OpenVPN, signed by Microsoft.
$source = 'https://github.com/OpenVPN/tap-windows6/releases/download/9.27.0/dist.win10.zip'
$sourceHash = '36e2609b7ceefedcb978ce5c48caf9e0e5af83423717c4e2e3c1d7ebca8f62a5'
$hashes = @{
    'devcon.exe'   = 'bee3a63db18565ab77ad5714594b658c1d47c7e475009b25d430df9ed634ea46'
    'OemVista.inf' = '1327ab3a8c50691f04bea8e2ca356c5b604092a719e219464f8cc4b42e192de9'
    'tap0901.cat'  = 'ee062e5ef2743ceab10c64830e4cefe52e35cc1ece85947ac4e61ddd1c0b05f7'
    'tap0901.sys'  = '581dcaace05d5c1ac9512457ff50565aca5d904d2c209bd3fc369ca4d4a0d2b1'
}
$home_ = Join-Path $env:ProgramFiles 'litedroid'
$log = Join-Path $home_ 'adapter.log'
$nat = 'litedroid'

# 192.168.88.0 is the usual home network of MikroTik routers, so no adapter is there.
function Get-Address([int]$Number) { "192.168.$(if ($Number -eq 8) { 80 } else { 80 + $Number }).1" }

function Get-Tap { Get-NetAdapter -IncludeHidden | Where-Object InterfaceDescription -like 'TAP-Windows Adapter V9*' }
function Get-Ours { Get-Tap | Where-Object Name -match '^litedroid \d+$' }

# Download the driver into a new folder and return the place of its files.
function Get-Driver([string]$Folder) {
    New-Item -ItemType Directory -Path $Folder | Out-Null
    $zip = Join-Path $Folder 'driver.zip'
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    $ProgressPreference = 'SilentlyContinue'
    Invoke-WebRequest -UseBasicParsing -Uri $source -OutFile $zip -TimeoutSec 120
    if ((Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash -ne $sourceHash) {
        throw 'the downloaded driver is not the one that was tested'
    }
    Expand-Archive -LiteralPath $zip -DestinationPath $Folder
    Join-Path $Folder 'dist.win10\amd64'
}

function Assert-Driver {
    foreach ($name in $hashes.Keys) {
        $file = Join-Path $home_ $name
        if (-not (Test-Path -LiteralPath $file)) { throw "$file is missing; install the adapters again first" }
        if ((Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash -ne $hashes[$name]) {
            throw "$name is not the file that was tested"
        }
    }
}

function Remove-Device($Adapter) {
    & (Join-Path $home_ 'devcon.exe') remove "@$($Adapter.PnPDeviceID)" | Write-Output
}

function New-Adapter([string]$Alias) {
    $before = @(Get-Tap | ForEach-Object InterfaceGuid)
    & (Join-Path $home_ 'devcon.exe') install (Join-Path $home_ 'OemVista.inf') tap0901 | Write-Output
    $new = $null
    foreach ($try in 1..60) {
        $new = Get-Tap | Where-Object InterfaceGuid -notin $before
        if ($new) { break }
        Start-Sleep -Milliseconds 500
    }
    if (-not $new) { throw 'Windows did not create the adapter' }
    try {
        Rename-NetAdapter -InputObject $new -NewName $Alias
    } catch {
        # Without its name nobody would find it again.
        Remove-Device $new
        throw
    }
}

function Install-Adapters([string]$From) {
    # Those that are there keep their addresses.
    $numbers = @(Get-Ours | ForEach-Object { [int]($_.Name -replace '\D') }) + $Count
    $Count = ($numbers | Measure-Object -Maximum).Maximum
    # Only as wide as needed: up to 192.168.87.255, or up to 192.168.95.255.
    $range = if ($Count -le 8) { '192.168.80.0/21' } else { '192.168.80.0/20' }
    $inRange = if ($Count -le 8) { '^192\.168\.8[0-7]\.' } else { '^192\.168\.(8\d|9[0-5])\.' }
    $names = 1..$Count | ForEach-Object { "litedroid $_" }
    $missing = @($names | Where-Object { $_ -notin @(Get-Ours | ForEach-Object Name) })
    $other = Get-NetNat -ErrorAction SilentlyContinue | Where-Object Name -ne $nat
    if ($other) { throw "Windows allows one address translation, and '$(@($other)[0].Name)' is already there" }
    $taken = Get-NetIPAddress -AddressFamily IPv4 |
        Where-Object { $_.IPAddress -match $inRange -and $_.InterfaceAlias -notmatch '^litedroid \d+$' }
    if ($taken) { throw "the network of '$(@($taken)[0].InterfaceAlias)' has the addresses needed here" }
    if ($missing) {
        # A new adapter restarts the driver of all others of this kind.
        $foreign = Get-Tap | Where-Object Name -notmatch '^litedroid \d+$'
        if ($foreign) { throw "'$(@($foreign)[0].Name)' of another program uses the same driver and would be disturbed" }
        if (Get-Ours | Where-Object Status -eq 'Up') { throw 'an adapter is in use; stop the phones with the direct network' }
    }
    foreach ($name in $hashes.Keys) {
        Copy-Item -LiteralPath (Join-Path $From $name) -Destination $home_ -Force
    }
    # Checked here, where only an administrator can still change them.
    Assert-Driver

    # First, because this is what may fail.
    $old = Get-NetNat -Name $nat -ErrorAction SilentlyContinue
    if ($old -and $old.InternalIPInterfaceAddressPrefix -ne $range) {
        Remove-NetNat -Name $nat -Confirm:$false
        $old = $null
    }
    if (-not $old) { New-NetNat -Name $nat -InternalIPInterfaceAddressPrefix $range | Out-Null }
    "address translation is on for $range"

    foreach ($number in 1..$Count) {
        $alias = "litedroid $number"
        $address = Get-Address $number
        if ($alias -in $missing) { New-Adapter $alias }
        # Only plain IPv4: no file sharing towards the phones.
        Get-NetAdapterBinding -Name $alias | Where-Object { $_.Enabled -and $_.ComponentID -ne 'ms_tcpip' } |
            Disable-NetAdapterBinding
        netsh interface ipv4 set address name="$alias" source=static address=$address mask=255.255.255.0 | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "no address for $alias" }
        Set-NetIPInterface -InterfaceAlias $alias -AddressFamily IPv4 -Forwarding Enabled -InterfaceMetric 5000
        Set-DnsClient -InterfaceAlias $alias -RegisterThisConnectionsAddress $false
        "$alias has $address"
    }
}

function Remove-Adapters {
    $ours = @(Get-Ours)
    if ($ours) {
        Assert-Driver
        foreach ($adapter in $ours) { Remove-Device $adapter }
        foreach ($try in 1..20) {
            if (-not (Get-Ours)) { break }
            Start-Sleep -Milliseconds 500
        }
        # The files stay for the next time, as removing needs them.
        if (Get-Ours) { throw 'Windows has not let go of an adapter yet; restart it and remove them again' }
    }
    Get-NetNat -Name $nat -ErrorAction SilentlyContinue | Remove-NetNat -Confirm:$false
    foreach ($name in $hashes.Keys) {
        Remove-Item -LiteralPath (Join-Path $home_ $name) -Force -ErrorAction SilentlyContinue
    }
    'removed; the driver stays in Windows, other programs may use it'
}

$folder = Join-Path ([IO.Path]::GetTempPath()) "litedroid-driver-$PID"
$me = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
$isAdministrator = $me.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
$code = 1
try {
    if ($Action -eq 'install' -and -not $Files) { $Files = Get-Driver $folder }
    if ($isAdministrator) {
        New-Item -ItemType Directory -Path $home_ -Force | Out-Null
        try {
            & { if ($Action -eq 'install') { Install-Adapters $Files } else { Remove-Adapters } } *>&1 |
                Tee-Object -FilePath $log
            $code = 0
        } catch {
            "failed: $($_.Exception.Message)" | Tee-Object -FilePath $log -Append
        }
    } else {
        $words = "-NoProfile -ExecutionPolicy Bypass -File `"$PSCommandPath`" -Action $Action -Count $Count"
        if ($Files) { $words += " -Files `"$Files`"" }
        $begun = Get-Date
        try {
            $run = Start-Process powershell.exe -Verb RunAs -Wait -PassThru -WindowStyle Hidden -ArgumentList $words
        } catch {
            # ERROR_CANCELLED, which Windows tells in its own language only.
            $no = [ComponentModel.Win32Exception]::new(1223).Message
            if ($_.Exception.Message.Contains($no)) { throw 'Windows was not allowed to add or remove adapters' }
            throw
        }
        if ((Test-Path $log) -and (Get-Item $log).LastWriteTime -ge $begun) { Get-Content $log }
        $code = $run.ExitCode
    }
} catch {
    "failed: $($_.Exception.Message)"
} finally {
    if (Test-Path $folder) { Remove-Item -LiteralPath $folder -Recurse -Force }
}
exit $code
