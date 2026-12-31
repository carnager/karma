# Karma

Karma is a Soulseek client in two parts. `karmad` is a daemon that stays
logged in, runs your transfers and shares your folders. You control it from a
web UI that's built into it, or from your own scripts: the UI uses the same
HTTP and WebSocket API as everything else.

It's written from scratch in Rust, with the UI in Svelte.

## What it does

- **Search** with filters for lossless or lossy, bitrate, sample rate and bit
  depth. If several people offer the exact same folder, you see it once and
  can choose who to get it from.
- **Downloads** survive restarts and resume partial files. If someone goes
  offline or leaves you stuck in their queue, Karma can get the same file from
  someone else.
- **Sharing**: pick folders in the UI. They're watched for changes. Others can
  find your files by searching, browse them and download them.
- **Wishlist**: searches that repeat in the background and tell you what's
  new. Nothing is downloaded on its own.
- **Chat**: private messages and rooms.
- **People**: buddies, blocked users, upload priority and notes.
- Speed limits, browser notifications, a profile with text and picture, and
  automatic port forwarding over UPnP or NAT-PMP.

Choose **Go offline** next to your connection status to disconnect from
Soulseek and stop automatic retries. The web UI stays available and you can
still queue downloads. **Go online** resumes unfinished downloads. Restarting
`karmad` also brings it back online.

## Install

### Arch, from the mooned repository

```sh
curl -s https://repo.mooned.de/mooned.asc | sudo pacman-key --add -
sudo pacman-key --lsign-key B097B6C54F621BF24368DD4EFB8B8F5E9BD55164
```

Add this to the end of `/etc/pacman.conf`:

```ini
[mooned]
Server = https://repo.mooned.de/$arch
```

Then run `sudo pacman -Syu karma-git`. Only `x86_64` is built. The recipe is in
`packaging/arch` if you'd rather run `makepkg -si` yourself.

### Release binaries

Each [release](https://github.com/carnager/karma/releases) has static `karmad`
binaries for `x86_64` and `aarch64` Linux, with `karmad.service` and
`config.example.toml`.

### Nix

The flake has the package (`karmad`), an overlay, and modules for NixOS and
Home Manager. Pin a release with `github:carnager/karma/v0.1.0`:

```nix
# flake.nix
inputs.karma.url = "github:carnager/karma";

# NixOS: a system service as user `karma`, at home in /var/lib/karma
imports = [ inputs.karma.nixosModules.default ];
services.karmad = {
  enable = true;
  openFirewall = true;                    # the peer port, not the web UI
  passwordFile = "/run/secrets/soulseek";
  settings = {
    soulseek.username = "your-username";
    shares.directories = [ "/srv/music" ];
  };
};

# or Home Manager: a user service, files in their usual places
imports = [ inputs.karma.homeManagerModules.default ];
services.karmad.enable = true;
```

`settings` is `config.toml` as Nix. If set, it replaces the file at every
start, so settings changed in the web UI last until then; left empty, you
write the file and the web UI keeps its changes. The login link for the
system service: `sudo -u karma karmad token --url --config
/var/lib/karma/config.toml --db /var/lib/karma/karma.db`.

### From source

You need Rust 1.91 or newer, Node and npm, and a C compiler (for SQLite).

```sh
(cd web && npm ci && npm run build)   # first: karmad embeds the result
cargo install --locked --path crates/karmad
```

`contrib/karmad.service` is a systemd user unit for this kind of install.

## Set up

Copy the example config and fill in your username and password. The package
puts it in `/usr/share/doc/karma-git/`; in the source it's
[`crates/karma-config/config.example.toml`](crates/karma-config/config.example.toml).

```sh
mkdir -p ~/.config/karma
install -m600 /usr/share/doc/karma-git/config.example.toml ~/.config/karma/config.toml
$EDITOR ~/.config/karma/config.toml

systemctl --user enable --now karmad
karmad token --url    # prints a link that logs your browser in
```

Soulseek creates the account the first time you log in, and there's no
password reset. If you lose the password, the account is gone. Instead of
writing it into the file you can set `password_command`, for example to
`pass show soulseek`.

An account can only be logged in once. If you use it in another client,
karmad gets disconnected.

Most settings can be changed in the UI, which writes them back to the config
file. Karma refuses to start if the file contains a key it doesn't know, so
typos don't go unnoticed.

Karma asks your router to forward its port (`listen_port`, 2234 by default).
Settings shows whether the router agreed. If it didn't, forward the TCP port
by hand.

### Over a VPN

On Linux, Karma can use Soulseek over a VPN while everything else on your
machine goes the usual way. Any WireGuard config works: your provider's or
your own. No app of the provider is needed.

1. Get a WireGuard config. For Proton VPN, make one on its website for a
   server that supports P2P, with "NAT-PMP (port forwarding)" turned on. This
   needs a paid plan.
2. In the web UI, open Settings and import the config under VPN. As it comes,
   it would send everything on your machine through the VPN; Karma makes a
   copy that doesn't.
3. On a desktop, that's it: NetworkManager starts the VPN, now and whenever
   you boot. Where it isn't there or doesn't let you, Karma shows commands
   that do the same with `wg-quick`, which needs root. Karma connects a few
   seconds after you ran them.

`karmad vpn yourfile.conf` does the same in a terminal; restart karmad
afterwards. The VPN is called `karma0`, unless you pass `--name`. If you have
a VPN running already, pick its interface in the settings instead.

By hand, add `Table = off` to the `[Interface]` part of the config, remove its
`DNS` line, and tell Karma:

```toml
[network]
interface = "karma0"           # Soulseek uses this or nothing
nat_pmp_gateway = "10.2.0.1"   # asks Proton VPN for a port
```

If your VPN gives you a fixed port, or you forward one on your own server,
leave the gateway empty and set the port in the settings to that one. Without a
forwarded port Karma works too, but peers who can't be reached either can't
connect to you.

- If the VPN goes down, Karma notices within about two minutes and keeps
  trying to connect; nothing goes around it. Only the name of the Soulseek server is looked up the usual way.
- A firewall on your machine has to let TCP connections in on the VPN's
  interface. Proton VPN's port changes, so allow all of them there.
- If nothing gets through with `Table = off`, a strict reverse path filter
  drops what comes in over the VPN. It is on if `sysctl
  net.ipv4.conf.karma0.rp_filter` says 1; set it to 2, systemd's default.
  On NixOS, set `networking.firewall.checkReversePath = "loose"`.

## Using the web UI

It's at <http://127.0.0.1:5030>. In search results, `/` jumps to the search
field, `j` and `k` move up and down the list, `Enter` shows a folder's files
and `d` downloads it.

karmad only listens on your own machine by default and has no TLS. To use it
from elsewhere, put it behind a reverse proxy that does.

## How downloads behave

- Downloads from people who are offline wait without taking up a slot, and
  start when the server says they're back.
- If someone is online but can't be reached, Karma tries again after 1, 2, 4
  and 8 minutes, then every 15. It gives up after 10 attempts.
- Karma looks for another source when the current one fails, when it has
  been offline or unreachable for 5 minutes, or when the remote queue hasn't
  moved for 30. The other file has to be the same size, and either have the
  same name or be in a folder whose audio files all match in size. Set
  `switch_sources = false` under `[downloads]` to turn this off.

The queue is kept in `~/.local/state/karma/karma.db` (or under
`$XDG_STATE_HOME`), along with messages, wishes, rooms and users.

## API

Everything is under `http://127.0.0.1:5030/api/v1`. Send the token from
`karmad token` as `Authorization: Bearer <token>`. For the WebSocket you can
use `?token=` instead. The OpenAPI description at `/api/v1/openapi.json` needs
no token.

```sh
curl -H "Authorization: Bearer $(karmad token)" \
     -H 'content-type: application/json' \
     -d '{"query":"artist album"}' \
     http://127.0.0.1:5030/api/v1/searches
```

| Route | |
|---|---|
| `GET /status` | account, connection, port, whether others can find and reach us |
| `POST /connect` | reconnect now, e.g. after using the account elsewhere |
| `GET/POST /searches`, `GET/DELETE /searches/{id}` | searches and their results |
| `GET/POST /downloads`, `DELETE /downloads/{id}` | the download queue |
| `DELETE /downloads?state=finished` | clear finished downloads (or `completed`, `failed`, `cancelled`) |
| `POST /downloads/{id}/retry` | start a failed or cancelled download again |
| `GET /downloads/{id}/sources`, `POST /downloads/switch` | who else has the file, and getting it from them |
| `GET /uploads`, `DELETE /uploads/{id}`, `DELETE /uploads` | what others download from us; cancel one, clear finished |
| `GET /users`, `PUT /users/{name}` | buddies, blocked users, upload priority, notes |
| `GET /users/{name}/info`, `/picture`, `/shares` | someone's profile and shared files |
| `GET /conversations`, `GET/POST/DELETE /conversations/{name}`, `POST …/read` | private messages |
| `GET /rooms`, `/rooms/public`, `GET/PUT/POST/DELETE /rooms/joined/{name}`, `POST …/read` | chat rooms |
| `GET/POST /wishes`, `GET/DELETE /wishes/{id}`, `POST /wishes/{id}/seen` | the wishlist |
| `GET /shares`, `POST /shares/rescan` | what's shared, scan progress, scan again |
| `GET/PUT /settings` | settings, saved to the config file |
| `GET/PUT/DELETE /profile/picture` | our picture; the profile text is a setting |
| `GET /directories?path=` | folders on the daemon's machine, for folder pickers |
| `GET /events` | WebSocket with everything that changes: status, settings, shares, searches, transfers, messages, rooms, users, wishes |

## Development

```
crates/
  karma-proto    the Soulseek protocol: messages to bytes and back, no I/O
  karma-core     networking: server, peers, searches, transfers, chat
  karma-shares   scans and indexes shared folders, reads audio properties
  karma-store    SQLite: downloads, messages, wishes, users, rooms, audio cache
  karma-portmap  port forwarding over UPnP and NAT-PMP
  karma-config   the config file
  karma-api      types of the HTTP/WebSocket API
  karmad         the daemon
  karma-testkit  a fake Soulseek server for tests
web/             the web UI: Svelte 5 and Tailwind
```

`cargo test --workspace` runs the tests. Debug builds of karmad read the UI
from `web/dist`, so after `npm run build` a reload is enough. For hot
reloading, run karmad and `npm run dev` in `web/`.

When the API changes, run `npm run gen:api` in `web/` to regenerate the
TypeScript types, then `npm run check`.

karma-core has a few examples for trying the network code without the daemon.
They log in with the account from your config, so stop karmad first.

```sh
cargo run -p karma-core --example login -- --seconds 30
cargo run -p karma-core --example peer -- --user SOMEONE
cargo run -p karma-core --example search -- "artist album" --seconds 20
cargo run -p karma-core --example download -- --user SOMEONE --path 'Music\Album\01.flac'
```

### Protocol

The main reference is `doc/SLSKPROTOCOL.md` from Nicotine+, plus soulseek-rs
where that leaves things open. Karma makes up no extensions of its own:
working with Nicotine+, SoulseekQt and slskd matters more.

Karma logs in as version 177, which is meant for experimental clients. It
doesn't have a version number of its own yet.

## License

GPL-3.0-or-later, see [LICENSE](LICENSE).
