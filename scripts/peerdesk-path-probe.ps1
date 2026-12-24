# Windows PowerShell 5.1+. stdout is CSV. Do not emit raw route or ping output.
[CmdletBinding()]
param(
    [ValidateRange(1, 86400)][int]$Count = 120,
    [string]$Gateway = ''
)
$ErrorActionPreference = 'Stop'

function Get-ProbeGateway {
    param([string]$Requested)
    # Active rows have five columns including a numeric combined metric.
    # Ignore localized headings and persistent entries (four columns).
    $best = [long]::MaxValue
    $candidate = ''
    $routes = & "$env:SystemRoot\System32\route.exe" print -4 2>$null
    if ($LASTEXITCODE -ne 0) { return $null }
    foreach ($row in $routes) {
        $cols = $row.Trim() -split '\s+'
        if ($cols.Length -ne 5 -or $cols[0] -ne '0.0.0.0' -or
            $cols[1] -ne '0.0.0.0' -or $cols[4] -notmatch '^[0-9]+$') { continue }
        if ($Requested -and $Requested -ne $cols[2]) { continue }
        if ([long]$cols[4] -lt $best) {
            $candidate = $cols[2]
            $best = [long]$cols[4]
        }
    }
    # Reject on-link routes, hostnames, shorthand, loopback and multicast.
    $addr = $null
    if (![System.Net.IPAddress]::TryParse($candidate, [ref]$addr)) { return $null }
    if ($addr.AddressFamily -ne 'InterNetwork' -or $addr.ToString() -ne $candidate) { return $null }
    $octet = $addr.GetAddressBytes()[0]
    if ($octet -eq 0 -or $octet -eq 127 -or $octet -ge 224) { return $null }
    return $addr
}

function Invoke-GatewayEcho {
    param([System.Net.IPAddress]$Target)
    $ping = [System.Net.NetworkInformation.Ping]::new()
    try {
        $reply = $ping.Send($Target, 1000, [byte[]]::new(32))
        if ($reply.Status -eq 'Success' -and $Target.Equals($reply.Address)) {
            return $reply.RoundtripTime
        }
    } finally {
        $ping.Dispose()
    }
}

'utc_ms,sample,rtt_ms,status'
$first = $null
for ($i = 1; $i -le $Count; $i++) {
    try { $gw = Get-ProbeGateway $Gateway } catch { $gw = $null }
    $ts = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
    $rtt = $null
    if ($null -eq $gw) {
        $status = 'no_gateway'
    } elseif ($null -ne $first -and !$first.Equals($gw)) {
        $status = 'gateway_changed'
    } else {
        $first = $gw
        try {
            $rtt = Invoke-GatewayEcho $gw
            if ($null -eq $rtt) { $status = 'no_reply' } else { $status = 'ok' }
        } catch {
            $status = 'probe_error'
        }
    }
    "$ts,$i,$rtt,$status"
    if ($i -lt $Count) { Start-Sleep -Seconds 1 }
}
