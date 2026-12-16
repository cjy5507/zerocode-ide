# ZeroIDE Mobile relay: operator runbook

The relay lets the ZeroIDE Mobile app reach one PC when the phone is not on
the PC's network. It is upstream bore 0.6.0's own server, unchanged, run by
you on a host that has a public IPv4 address. This folder ships no server
code: only `zeroide-relay.sh`, which checks its inputs and then starts that
server, and this runbook.

The relay only carries bytes. Each phone's TLS session ends on the PC, with
the PC's own certificate, which the phone pinned from the PC's QR code. The
relay never holds a key that can read or change that traffic.

## Trust model

- **One relay instance serves one PC.** Each instance has its own secret, its
  own tunnel port and its own IPv4 address, because bore's control port is
  always 7835. There is no multi-tenant mode: anyone who holds an instance's
  secret can claim every port that instance lends, so the launcher lends
  exactly one.
- **The secret protects the relay, not the phone's traffic.** With it, a
  machine can hold the tunnel port; without it, the relay refuses to lend the
  port. Phone-to-PC confidentiality rests on the pinned TLS certificate, not
  on this secret.
- **The secret stays out of the QR code, the phone, every command line, Git,
  any workspace, and the PC app's environment.** The PC reads it from a file
  that only the PC's user can read.
- **The relay can see** the PC's and the phones' IP addresses, connection
  times and sizes, bore's control messages (the port number and random
  connection ids, sent in plain text between the PC and the relay), and the
  TLS name `phone.zeroide.invalid`, which every PC uses.
- **bore's check is one-way.** The PC proves that it knows the secret, but
  the relay proves nothing to the PC. A machine that pretends to be the relay
  (for example after a DNS takeover) can make the PC show the relay as
  connected. It still cannot read or answer a phone, because the phone checks
  the PC's pinned certificate.

## What the relay needs

- A host with a public IPv4 address. A DNS name such as `relay.example.com`
  with an A record is optional. IPv6-only relays are not supported in this
  version.
- Two TCP ports open in the firewall: 7835 for the PC (limit it to the PC's
  address if that address is fixed), and the tunnel port for phones. Open
  nothing else.
- bore 0.6.0, pinned:

  ```sh
  cargo install bore-cli --version 0.6.0 --locked
  bore --version   # prints: bore-cli 0.6.0
  ```

  `--version 0.6.0` installs exactly that release. Its crate checksum is
  `sha256:4af1367da96d5aa80e51e18aa9dd463df927fb5b89c46ec0ca7f12002132a0f0`,
  the same value as the crates.io index. Its source is the repository that
  the crate's `repository` field names, at tag `v0.6.0`, commit
  `8e059cdaf993d25d92080a2b28a71949a4545d03`. bore is MIT-licensed, and its
  licence notice ships inside the crate.

## Set up the relay host

1. Make a service user and the secret. `openssl rand -hex 32` writes 64
   random hex digits and a newline:

   ```sh
   sudo useradd --system --no-create-home --shell /usr/sbin/nologin zeroide-relay
   sudo install -d -m 700 -o zeroide-relay -g zeroide-relay /etc/zeroide-relay
   sudo sh -c 'umask 077; openssl rand -hex 32 > /etc/zeroide-relay/relay-secret'
   sudo chown zeroide-relay:zeroide-relay /etc/zeroide-relay/relay-secret
   sudo chmod 400 /etc/zeroide-relay/relay-secret
   ```

2. Install the launcher where the service can run it:

   ```sh
   sudo install -m 755 zeroide-relay.sh /usr/local/bin/zeroide-relay.sh
   ```

3. Smoke-test it on loopback before opening the firewall. Without `--bind`,
   the launcher listens on 127.0.0.1 only:

   ```sh
   sudo -u zeroide-relay /usr/local/bin/zeroide-relay.sh --check \
       --port 24080 --secret-file /etc/zeroide-relay/relay-secret
   sudo -u zeroide-relay /usr/local/bin/zeroide-relay.sh \
       --port 24080 --secret-file /etc/zeroide-relay/relay-secret &
   nc -z 127.0.0.1 7835 && echo "control port answers"
   nc -z 127.0.0.1 24080 || echo "tunnel port stays closed until the PC holds it"
   kill %1
   ```

4. Run it for real under a service manager, bound to the host's public
   address (`192.0.2.10` below stands for that address):

   ```ini
   # /etc/systemd/system/zeroide-relay.service
   [Unit]
   Description=ZeroIDE Mobile relay (bore 0.6.0) for one PC
   Wants=network-online.target
   After=network-online.target

   [Service]
   User=zeroide-relay
   ExecStart=/usr/local/bin/zeroide-relay.sh --bind 192.0.2.10 --port 24080 --secret-file /etc/zeroide-relay/relay-secret
   Restart=on-failure
   RestartSec=5
   NoNewPrivileges=yes
   ProtectSystem=strict
   ProtectHome=yes
   PrivateTmp=yes
   PrivateDevices=yes
   CapabilityBoundingSet=

   [Install]
   WantedBy=multi-user.target
   ```

   A tunnel port of 443 needs the right to bind a low port: replace the empty
   `CapabilityBoundingSet=` with `CapabilityBoundingSet=CAP_NET_BIND_SERVICE`
   and add `AmbientCapabilities=CAP_NET_BIND_SERVICE`.

The launcher refuses to start, exiting with code 64 and a one-line reason,
when `--bind` is not one IPv4 address; when the port is not 443 or
1024-65535, or is 7835; when the secret file is not an absolute path to a
plain file that belongs to the service user with mode 600 or 400; when the
file itself or a folder on its path is a link; when the file holds more than
one line; when the secret is not 32 to 512 characters from
`A-Z a-z 0-9 - . _ ~ + / =`, or repeats fewer than 8 different characters; or
when bore is not exactly 0.6.0.

## Configure the PC

1. Copy the secret to the PC over a channel you trust (for example `scp`
   over SSH), into a file that only the PC's user can read:
   - **macOS and Linux:** for example `~/.config/zeroide/relay-secret`, with
     `chmod 600`. The PC refuses a link, a path through a folder that is a
     link, a file another user owns, and a file with any group or other
     permission bit. On macOS `/etc`, `/tmp` and `/var` are links, so a file
     below them is named by its real path under `/private`; `pwd -P` in the
     file's folder prints that folder's real path.
   - **Windows:** a file inside your own profile folder (for example
     `%USERPROFILE%\.zeroide\relay-secret`) on a local disk. The PC refuses a
     file outside the profile, and a file or folder on the way that is a link
     or a junction. Do not use a OneDrive or other redirected folder. The PC
     also reads the opened file's owner and access list. The owner must be
     you, SYSTEM or Administrators, and no account other than those three may
     be granted any access. A file whose access list the PC cannot read is
     refused. A file made in the profile usually passes; if it does not,
     `icacls "%USERPROFILE%\.zeroide\relay-secret" /inheritance:r /grant:r "%USERNAME%:F"`
     leaves you as the only account granted access.
   - The file holds the one line and nothing else. A final `\n` is fine, and
     on the PC a final `\r\n` is fine too.
2. Give the PC app two settings, and nothing more:

   | Setting | Value |
   |---|---|
   | `ZEROIDE_MOBILE_RELAY` | the relay's `host:port`, for example `relay.example.com:24080` |
   | `ZEROIDE_MOBILE_RELAY_SECRET_FILE` | the absolute path of the secret file |

   - **macOS:** `launchctl setenv ZEROIDE_MOBILE_RELAY relay.example.com:24080`
     and `launchctl setenv ZEROIDE_MOBILE_RELAY_SECRET_FILE "$HOME/.config/zeroide/relay-secret"`,
     then quit and reopen the app.
   - **Windows:** `setx ZEROIDE_MOBILE_RELAY relay.example.com:24080` and
     `setx ZEROIDE_MOBILE_RELAY_SECRET_FILE "%USERPROFILE%\.zeroide\relay-secret"`,
     then restart the app.
   - **Linux:** set both in your session's environment (for example
     `~/.config/environment.d/`), then log in again.

   Never put the secret itself in an environment variable. The PC refuses to
   use a relay at all while `ZEROIDE_MOBILE_RELAY_SECRET` is set.
3. Start "Mobile app" in the PC's phone settings. The PC reads both settings
   at that moment. With neither setting, app mode runs without a relay. With
   only one setting, or with a value it refuses, app mode reports
   `tls-address`. Neither the path nor the secret appears in that report or
   in any log.

The PC accepts as `ZEROIDE_MOBILE_RELAY` a DNS name of two or more labels or
a dotted IPv4 address, a colon, and a port of 443 or 1024-65535 other than
7835. It refuses URLs, paths, user names, IPv6, a trailing dot, wildcards,
`localhost`, local and special-use names (`.local`, `.lan`, `.home`,
`.home.arpa`, `.internal`, `.corp`, `.test`, `.invalid`, `.example`,
`.onion` and others), and private, shared, loopback, link-local,
documentation, benchmarking, multicast and reserved IPv4 addresses. A name
is resolved each time the PC connects, and only its public IPv4 addresses are
dialled.

## What the PC does

- It connects to port 7835, answers bore's challenge, asks for exactly its
  tunnel port, and counts the relay as connected only once the relay confirms
  that port. A relay that asks no challenge, or that lends another port, is
  never used.
- Each phone connection the relay announces gets a new connection to port
  7835 with its own challenge. The phone's TLS ends on the PC with the same
  certificate and pairing rules as a direct connection. The PC serves at most
  32 such connections at once and ignores the rest. A connection that has not
  finished TLS within 10 seconds is closed.
- The relay sends a heartbeat at least every half second. After 5 seconds of
  silence the PC treats the relay as gone. It reconnects quietly, after 1
  second at first and then twice as long each time, up to 30 seconds.
- Turning app mode off closes the control connection and every relayed
  connection at once, and stops reconnecting.

## Known limits

- **bore's server holds the secret in its own environment** (`BORE_SECRET`).
  Root and the service user can read it from the running process. The
  launcher never passes it as `--secret`, which would show in the process
  list.
- **A silent loss can keep the port taken for a while.** When the PC drops
  off the network without closing its connection, the relay keeps the port
  until its kernel gives up on that TCP connection, about 15 minutes with
  Linux defaults. Until then the PC's new connection is told the port is in
  use, and it keeps retrying. `sysctl net.ipv4.tcp_retries2=8` on the relay
  host shortens the wait to about 2 minutes.
- **bore's server has no connection limit of its own.** Limit the rate of new
  connections to the tunnel port in the firewall if the host needs it.

## Tests

The PC side has automated tests in
`crates/zerocode-shell/src/phone_link/app_relay.rs`. They run on loopback only
and reach no network:

```sh
cargo test -p zerocode-shell --locked app_relay
```

On Windows, the check of the secret file's owner and access list is tested in
`zerocode-orchestrator`, on a real file whose access list the test changes
with `icacls`:

```sh
cargo test -p zerocode-orchestrator --locked handle_privacy
```

`upstream_bore_on_loopback_carries_only_ciphertext_and_the_pc_follows_it` runs
upstream bore 0.6.0's own server in-process on 127.0.0.1, so loopback port
7835 must be free while it runs (it waits up to a minute for it). The test
checks that phones are served through the relay and that the relay carries
only ciphertext. It also checks that the PC goes offline when the relay
stops and comes back when the relay returns. A relay with another secret or
another port never shows as connected, and stopping the PC's relay task
closes its connections and frees the port.
