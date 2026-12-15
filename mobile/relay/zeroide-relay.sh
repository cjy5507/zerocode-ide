#!/bin/sh
# Starts upstream bore 0.6.0's own server as one PC's ZeroIDE Mobile relay:
# one secret, one tunnel port, listening only on the address named.
#
#   zeroide-relay.sh --port PORT --secret-file /ABSOLUTE/PATH [--bind IPV4] [--check]
#
#   --port         the PC's tunnel port: 443, or 1024-65535 but not 7835
#   --secret-file  a plain file only this user can read, named by a path with
#                  no link in it, holding one line of 32 to 512 characters
#                  from A-Z a-z 0-9 - . _ ~ + / =
#   --bind         where both ports listen; 127.0.0.1 unless named, so a
#                  forgotten flag never opens a public listener
#   --check        check everything, say where it would listen, and exit
#
# The secret reaches bore through bore's own BORE_SECRET environment value. It
# is in no argument and in no output of this script. ZEROIDE_RELAY_BORE names
# the bore binary when it is not `bore` on PATH. README.md beside this file is
# the runbook.
set -eu
LC_ALL=C
export LC_ALL

bind=127.0.0.1
port=
secret_file=
check=no

refuse() {
    printf 'zeroide-relay: %s\n' "$1" >&2
    exit 64
}

while [ "$#" -gt 0 ]; do
    case $1 in
        --bind | --port | --secret-file)
            [ "$#" -ge 2 ] || refuse "$1 needs a value"
            case $1 in
                --bind) bind=$2 ;;
                --port) port=$2 ;;
                --secret-file) secret_file=$2 ;;
            esac
            shift 2
            ;;
        --check)
            check=yes
            shift
            ;;
        *) refuse "unknown argument; the top of this script lists the four" ;;
    esac
done

is_ipv4() {
    case $1 in
        '' | *[!0-9.]* | .* | *. | *..*) return 1 ;;
    esac
    old_ifs=$IFS
    IFS=.
    set -f
    # shellcheck disable=SC2086 # split on the dots on purpose
    set -- $1
    set +f
    IFS=$old_ifs
    [ "$#" -eq 4 ] || return 1
    for octet do
        case $octet in
            0) ;;
            0* | ????*) return 1 ;;
        esac
        [ "$octet" -le 255 ] || return 1
    done
}
is_ipv4 "$bind" || refuse "--bind must be one IPv4 address, such as 127.0.0.1"

case $port in
    '' | *[!0-9]* | 0*) refuse "--port must be a decimal port number" ;;
esac
if [ "${#port}" -gt 5 ] || { [ "$port" -ne 443 ] && { [ "$port" -lt 1024 ] || [ "$port" -gt 65535 ]; }; }; then
    refuse "--port must be 443 or 1024-65535"
fi
[ "$port" -ne 7835 ] || refuse "--port 7835 is bore's control port"

case $secret_file in
    /*) ;;
    *) refuse "--secret-file must be an absolute path" ;;
esac
case /$secret_file/ in
    */../* | */./*) refuse "--secret-file must not pass through . or .." ;;
esac
folder=${secret_file%/*}
while [ -n "$folder" ]; do
    [ ! -L "$folder" ] || refuse "a folder on the secret file's path is a link; name its real path"
    folder=${folder%/*}
done
if [ -L "$secret_file" ] || [ ! -f "$secret_file" ]; then
    refuse "the secret file must be a plain file, not a link"
fi
listing=$(ls -ln -- "$secret_file") || refuse "the secret file cannot be read"
case ${listing%% *} in
    -r[w-]------- | -r[w-]-------[.@]) ;;
    *) refuse "the secret file must be readable by its owner only (chmod 600)" ;;
esac
set -f
# shellcheck disable=SC2086 # split the listing into its fields on purpose
set -- $listing
set +f
[ "$3" = "$(id -u)" ] || refuse "the secret file must belong to the user that runs the relay"
lines=$(wc -l <"$secret_file" | tr -d ' ')
[ "$lines" -le 1 ] || refuse "the secret file must hold one line"
secret=$(cat -- "$secret_file")
case $secret in
    *[!A-Za-z0-9._~+/=-]*) refuse "the secret must be letters, digits and - . _ ~ + / = only" ;;
esac
if [ "${#secret}" -lt 32 ] || [ "${#secret}" -gt 512 ]; then
    refuse "the secret must be 32 to 512 characters long"
fi
variety=$(printf '%s' "$secret" | fold -w 1 | sort -u | wc -l | tr -d ' ')
[ "$variety" -ge 8 ] || refuse "the secret repeats too few characters to be random"

bore=${ZEROIDE_RELAY_BORE:-bore}
version=$("$bore" --version 2>/dev/null) || refuse "bore is not installed; README.md says how"
case $version in
    *' 0.6.0') ;;
    *) refuse "bore must be version 0.6.0 exactly; README.md says how" ;;
esac

if [ "$check" = yes ]; then
    printf 'zeroide-relay: ready: control port 7835 and tunnel port %s on %s\n' "$port" "$bind"
    exit 0
fi
BORE_SECRET=$secret
export BORE_SECRET
unset secret
exec "$bore" server --bind-addr "$bind" --bind-tunnels "$bind" --min-port "$port" --max-port "$port"
