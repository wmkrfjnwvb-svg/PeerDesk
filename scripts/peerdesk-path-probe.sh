#!/bin/sh
# One IPv4 ICMP echo per sample, to a listed default gateway only.
# stdout is CSV. Do not forward subprocess output (addresses, interface names).
set -eu
export LC_ALL=C
count=${1-120}
wanted=${2-}
case "$count" in ''|0*|*[!0-9]*|??????*) count=0 ;; esac
if [ "$#" -gt 2 ] || [ "$count" -lt 1 ] || [ "$count" -gt 86400 ]; then
    echo 'usage: sh peerdesk-path-probe.sh [count:1..86400] [default-gateway-ipv4]' >&2
    exit 2
fi
os=$(uname -s)
utc_ms() {
    case "$os" in
        Darwin) perl -MTime::HiRes=time -e 'printf "%.0f\n", int(time()*1000)' ;;
        *) date -u +%s%3N ;;
    esac
}

# Prefer the lowest metric. An on-link default without a gateway is not
# permission to try a different network. Explicit selection can disambiguate.
gateway() {
    case "$os" in
        Darwin)
            if [ -n "$wanted" ]; then
                netstat -rn -f inet | awk -v ip="$wanted" '$1=="default" && $2==ip {print $2; exit}'
            else
                route -n get default | awk '$1=="gateway:" {print $2; exit}'
            fi ;;
        Linux)
            ip -4 route show default | awk -v ip="$wanted" '
                $1=="default" && $0 !~ / linkdown( |$)/ {
                    gw=""; cost=0
                    for (j=2;j<NF;j++) {
                        if ($j=="via") gw=$(j+1)
                        if ($j=="metric") cost=$(j+1)+0
                    }
                    if (ip!="" && gw!=ip) next
                    if (!found || cost<best) {found=1; best=cost; next_hop=gw}
                }
                END {if (found) print next_hop}' ;;
    esac
}

valid_ipv4() {
    case "$1" in ''|*[!0-9.]*) return 1 ;; esac
    printf '%s\n' "$1" | awk -F '[.]' '
        NF!=4 || $1<1 || $1==127 || $1>=224 {exit 1}
        {for(i=1;i<=4;i++) if ($i !~ /^(0|[1-9][0-9]?[0-9]?)$/ || $i>255) exit 1}'
}

probe() {
    case "$os" in
        Darwin) ping -n -c 1 -W 1000 -t 1 -s 32 "$1" ;;
        Linux) ping -n -c 1 -W 1 -w 1 -s 32 "$1" ;;
    esac
}

printf 'utc_ms,sample,rtt_ms,status\n'
first=''
i=1
while [ "$i" -le "$count" ]; do
    gw=''
    if [ -z "$wanted" ] || valid_ipv4 "$wanted"; then
        gw=$(gateway 2>/dev/null) || gw=''
    fi
    ts=$(utc_ms 2>/dev/null) || ts=''
    case "$ts" in ''|*[!0-9]*) printf ',%s,,clock_error\n' "$i"; exit 1 ;; esac
    rtt=''
    if ! valid_ipv4 "$gw" || { [ -n "$wanted" ] && [ "$gw" != "$wanted" ]; }; then
        status=no_gateway
    elif [ -n "$first" ] && [ "$gw" != "$first" ]; then
        status=gateway_changed
    elif ! command -v ping >/dev/null; then
        status=probe_error
    else
        first=$gw
        if reply=$(probe "$gw" 2>/dev/null); then
            # Match the reply, not an ICMP error or the summary statistics.
            rtt=$(printf '%s\n' "$reply" | awk -v gw="$gw" '
                $2=="bytes" && $3=="from" && $4==gw ":" {
                    for(j=5;j<=NF;j++) if ($j ~ /^time=[0-9]+([.][0-9]+)?$/) {
                        print substr($j,6); exit
                    }
                }')
            if [ -n "$rtt" ]; then status=ok; else status=probe_error; fi
        else
            status=no_reply
        fi
    fi
    printf '%s,%s,%s,%s\n' "$ts" "$i" "$rtt" "$status"
    i=$((i+1))
    if [ "$i" -le "$count" ]; then sleep 1; fi
done
